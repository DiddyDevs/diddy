//! Pictures and sound between `diddy-rtc` and libwebrtc.

use diddy_rtc::media::{AudioFrame, I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::audio_frame::AudioFrame as NativeAudioFrame;
use livekit::webrtc::video_frame::native::VideoFrameBufferExt as _;
use livekit::webrtc::video_frame::{
    BoxVideoFrame, I420Buffer as NativeBuffer, VideoFrame as NativeVideoFrame,
    VideoRotation as NativeRotation,
};

/// The size of one plane of colour of a picture this large.
fn colour_size(width: u32, height: u32) -> (u32, u32) {
    (width.div_ceil(2), height.div_ceil(2))
}

/// Copies a plane of `width` × `height` between buffers with rows of different lengths. `None` if
/// one of them is too small for it.
fn copy_plane(
    from: &[u8],
    from_stride: u32,
    to: &mut [u8],
    to_stride: u32,
    (width, height): (u32, u32),
) -> Option<()> {
    let (width, height) = (width as usize, height as usize);
    let (from_stride, to_stride) = (from_stride as usize, to_stride as usize);
    if width == 0 || height == 0 || from_stride < width || to_stride < width {
        return None;
    }
    // The last row may end with the picture.
    let needed = |stride: usize| stride.checked_mul(height - 1)?.checked_add(width);
    let from = from.get(..needed(from_stride)?)?;
    let to = to.get_mut(..needed(to_stride)?)?;
    if from_stride == to_stride {
        to.copy_from_slice(from);
        return Some(());
    }
    for (from, to) in from.chunks(from_stride).zip(to.chunks_mut(to_stride)) {
        to[..width].copy_from_slice(&from[..width]);
    }
    Some(())
}

/// For libwebrtc, copied once. `None` if the planes do not hold a picture of that size.
pub fn to_native(frame: &VideoFrame) -> Option<NativeVideoFrame<NativeBuffer>> {
    let from = &frame.buffer;
    let size = (from.width, from.height);
    let colour = colour_size(from.width, from.height);
    // Before libwebrtc allocates anything: it aborts on sizes it does not like.
    let largest = i32::MAX as u32 / 4;
    if size.0 == 0 || size.1 == 0 || size.0.checked_mul(size.1)? > largest {
        return None;
    }
    let mut buffer = NativeBuffer::new(from.width, from.height);
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    copy_plane(&from.data_y, from.stride_y, y, stride_y, size)?;
    copy_plane(&from.data_u, from.stride_u, u, stride_u, colour)?;
    copy_plane(&from.data_v, from.stride_v, v, stride_v, colour)?;
    Some(NativeVideoFrame {
        rotation: match frame.rotation {
            VideoRotation::Deg0 => NativeRotation::VideoRotation0,
            VideoRotation::Deg90 => NativeRotation::VideoRotation90,
            VideoRotation::Deg180 => NativeRotation::VideoRotation180,
            VideoRotation::Deg270 => NativeRotation::VideoRotation270,
        },
        timestamp_us: frame.timestamp_us,
        frame_metadata: None,
        buffer,
    })
}

/// From libwebrtc, rows as long as they are there. Copied once; a picture that a decoder of the
/// system left in its own format is converted before.
pub fn from_native(frame: &BoxVideoFrame) -> VideoFrame {
    let converted;
    let buffer = match frame.buffer.as_i420() {
        Some(buffer) => buffer,
        None => {
            converted = frame.buffer.to_i420();
            &converted
        }
    };
    VideoFrame {
        buffer: copy_out(buffer),
        rotation: match frame.rotation {
            NativeRotation::VideoRotation0 => VideoRotation::Deg0,
            NativeRotation::VideoRotation90 => VideoRotation::Deg90,
            NativeRotation::VideoRotation180 => VideoRotation::Deg180,
            NativeRotation::VideoRotation270 => VideoRotation::Deg270,
        },
        timestamp_us: frame.timestamp_us,
    }
}

fn copy_out(buffer: &NativeBuffer) -> I420Buffer {
    use livekit::webrtc::video_frame::VideoBuffer as _;

    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y, u, v) = buffer.data();
    I420Buffer {
        width: buffer.width(),
        height: buffer.height(),
        data_y: y.to_vec(),
        stride_y,
        data_u: u.to_vec(),
        stride_u,
        data_v: v.to_vec(),
        stride_v,
    }
}

pub fn audio_to_native(frame: AudioFrame) -> NativeAudioFrame<'static> {
    NativeAudioFrame {
        data: frame.data.into(),
        sample_rate: frame.sample_rate,
        num_channels: frame.num_channels,
        samples_per_channel: frame.samples_per_channel,
    }
}

pub fn audio_from_native(frame: NativeAudioFrame<'static>) -> AudioFrame {
    AudioFrame {
        data: frame.data.into_owned(),
        sample_rate: frame.sample_rate,
        num_channels: frame.num_channels,
        samples_per_channel: frame.samples_per_channel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture in which every pixel has another value, and what lies between the rows is 255.
    fn picture(width: u32, height: u32, padding: u32) -> VideoFrame {
        let plane = |(width, height): (u32, u32), first: u32| {
            (0..height)
                .flat_map(|row| {
                    (0..width + padding).map(move |col| {
                        if col < width {
                            ((first + row * width + col) % 251) as u8
                        } else {
                            255
                        }
                    })
                })
                .collect::<Vec<_>>()
        };
        let colour = colour_size(width, height);
        VideoFrame {
            buffer: I420Buffer {
                width,
                height,
                data_y: plane((width, height), 0),
                stride_y: width + padding,
                data_u: plane(colour, 60),
                stride_u: colour.0 + padding,
                data_v: plane(colour, 120),
                stride_v: colour.0 + padding,
            },
            rotation: VideoRotation::Deg90,
            timestamp_us: 7,
        }
    }

    fn boxed(frame: NativeVideoFrame<NativeBuffer>) -> BoxVideoFrame {
        NativeVideoFrame {
            rotation: frame.rotation,
            timestamp_us: frame.timestamp_us,
            frame_metadata: None,
            buffer: Box::new(frame.buffer),
        }
    }

    #[test]
    fn a_picture_survives_the_way_through_with_any_size_and_padding() {
        for (width, height) in [(1, 1), (3, 5), (16, 16), (641, 479)] {
            for padding in [0, 1, 13] {
                let native = to_native(&picture(width, height, padding)).unwrap();
                let back = from_native(&boxed(native));
                assert_eq!(
                    back,
                    picture(width, height, 0),
                    "{width}x{height}+{padding}"
                );
            }
        }
    }

    #[test]
    fn the_last_row_need_not_be_padded() {
        let mut frame = picture(4, 4, 3);
        for plane in [
            &mut frame.buffer.data_y,
            &mut frame.buffer.data_u,
            &mut frame.buffer.data_v,
        ] {
            plane.truncate(plane.len() - 3);
        }
        let native = to_native(&frame).unwrap();
        assert_eq!(from_native(&boxed(native)), picture(4, 4, 0));
    }

    #[test]
    fn planes_that_are_too_small_are_no_picture() {
        let broken: [fn(&mut I420Buffer); 6] = [
            |b| b.data_y.truncate(10),
            |b| b.data_v.clear(),
            |b| b.stride_y = 3,
            |b| b.stride_u = u32::MAX,
            |b| b.width = 0,
            |b| (b.width, b.height) = (u32::MAX, u32::MAX),
        ];
        for breaks in broken {
            let mut frame = picture(4, 4, 0);
            breaks(&mut frame.buffer);
            assert!(to_native(&frame).is_none());
        }
    }

    #[test]
    fn sound_keeps_its_samples() {
        let frame = AudioFrame {
            data: vec![1, -2, 3, i16::MIN],
            sample_rate: 48_000,
            num_channels: 2,
            samples_per_channel: 2,
        };
        assert_eq!(audio_from_native(audio_to_native(frame.clone())), frame);
    }
}
