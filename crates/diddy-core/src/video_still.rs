//! What a video that is about to be sent says about itself: its size, its length and a picture out
//! of it. Without them whoever gets it sees an empty box of any shape until it plays.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use diddy_video::{VideoDecoder, VideoFile, VideoFrame};

use crate::media_message::AttachmentSource;

/// The longest side of the picture, enough for a phone's screen.
const LONGEST: u32 = 1280;

/// Where to look for the picture: a moment in, because many videos begin with an empty one, and
/// later in one that fades in.
const MOMENTS: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_secs(1),
    Duration::from_secs(3),
];

/// The mean brightness, 0 to 255, up to which a picture shows nothing.
const DARK: u64 = 12;

pub(crate) struct VideoPlan {
    pub width: u32,
    pub height: u32,
    pub duration: Duration,
    /// `None` for a video that Diddy has no decoder for.
    pub picture: Option<image::RgbImage>,
}

/// Blocking: it decodes. `None` for a file that is no MP4 or QuickTime video Diddy can read, which
/// is sent without all this.
pub(crate) fn plan(bytes: Arc<Vec<u8>>) -> Option<VideoPlan> {
    plan_file(VideoFile::open(bytes).ok()?)
}

fn plan_file(file: VideoFile) -> Option<VideoPlan> {
    let info = file.info();
    if info.width == 0 || info.height == 0 {
        return None;
    }
    let picture = still(file, info.duration)
        .inspect_err(|err| tracing::debug!("a video without a picture: {err:#}"))
        .ok();
    Some(VideoPlan {
        width: info.width,
        height: info.height,
        duration: info.duration,
        picture,
    })
}

/// The picture for a staged video card. Blocking.
pub fn video_picture(source: AttachmentSource) -> Option<image::RgbImage> {
    let file = match source {
        AttachmentSource::Path(path) => VideoFile::from_file(std::fs::File::open(path).ok()?),
        AttachmentSource::Bytes { bytes, .. } => VideoFile::open(bytes),
    };
    plan_file(file.ok()?)?.picture
}

/// The picture of a video that waits to be sent, as a JPEG. Blocking.
pub fn video_poster(source: AttachmentSource) -> Option<Vec<u8>> {
    let picture = video_picture(source)?;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode_image(&picture)
        .ok()?;
    Some(jpeg)
}

/// The first picture at one of [`MOMENTS`] that shows something, or else the last one tried.
fn still(file: VideoFile, duration: Duration) -> Result<image::RgbImage> {
    let moments = moments(duration);
    let mut decoder = VideoDecoder::new(file, moments[0], (LONGEST, LONGEST))?;
    let mut last = None;
    for (index, moment) in moments.into_iter().enumerate() {
        if index > 0 {
            decoder.seek(moment)?;
        }
        let Some(frame) = decoder.next_frame()? else {
            break;
        };
        let picture = rgb_of(&frame).context("a frame of an odd size")?;
        let shows = !is_dark(&picture);
        last = Some(picture);
        if shows {
            break;
        }
    }
    last.context("a video without frames")
}

/// [`MOMENTS`] in the first half of the video; always one.
fn moments(duration: Duration) -> Vec<Duration> {
    let half = duration / 2;
    let mut moments = vec![MOMENTS[0].min(half)];
    moments.extend(MOMENTS[1..].iter().filter(|moment| **moment <= half));
    moments
}

fn is_dark(picture: &image::RgbImage) -> bool {
    let (sum, count) = picture
        .as_raw()
        .iter()
        .fold((0_u64, 0_u64), |(sum, count), value| {
            (sum + u64::from(*value), count + 1)
        });
    sum <= DARK * count
}

pub(crate) fn rgb_of(frame: &VideoFrame) -> Option<image::RgbImage> {
    let rgb = frame
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[blue, green, red, _]| [red, green, blue])
        .collect();
    image::RgbImage::from_raw(frame.width, frame.height, rgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIP: &[u8] = include_bytes!("../../diddy-video/src/fixtures/clip.mp4");
    const PORTRAIT: &[u8] =
        include_bytes!("../../diddy-video/src/fixtures/hevc-portrait-10bit.mp4");

    #[test]
    fn a_video_tells_its_size_and_length_and_has_a_picture() {
        let plan = plan(Arc::new(CLIP.to_vec())).unwrap();
        assert_eq!((plan.width, plan.height), (64, 48));
        assert!(plan.duration > Duration::ZERO);
        let picture = plan.picture.unwrap();
        assert_eq!((picture.width(), picture.height()), (64, 48));
    }

    #[test]
    fn a_video_of_a_phone_held_upright_is_upright() {
        let plan = plan(Arc::new(PORTRAIT.to_vec())).unwrap();
        assert!(plan.height > plan.width, "{} × {}", plan.width, plan.height);
        let picture = plan.picture.unwrap();
        assert!(picture.height() > picture.width());
    }

    #[test]
    fn what_is_no_video_has_no_plan() {
        assert!(plan(Arc::new(b"not a video".to_vec())).is_none());
        assert!(plan(Arc::new(Vec::new())).is_none());
    }

    #[test]
    fn a_waiting_video_has_a_picture_from_memory_and_from_the_disk() {
        let bytes = AttachmentSource::Bytes {
            filename: "clip.mp4".into(),
            bytes: Arc::new(CLIP.to_vec()),
        };
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), CLIP).unwrap();
        for source in [bytes, AttachmentSource::Path(file.path().to_owned())] {
            let raw = video_picture(source.clone()).unwrap();
            assert_eq!(raw.dimensions(), (64, 48));
            let jpeg = video_poster(source).unwrap();
            let picture = image::load_from_memory(&jpeg).unwrap();
            assert_eq!((picture.width(), picture.height()), (64, 48));
        }
        assert!(video_poster(AttachmentSource::Path("/nowhere.mp4".into())).is_none());
    }

    #[test]
    fn it_looks_later_only_as_far_as_the_video_goes() {
        let ms = Duration::from_millis;
        assert_eq!(moments(Duration::ZERO), [Duration::ZERO]);
        assert_eq!(moments(ms(60)), [ms(30)]);
        assert_eq!(moments(ms(2500)), [ms(50), ms(1000)]);
        assert_eq!(moments(ms(60_000)), MOMENTS);
    }

    #[test]
    fn a_black_picture_shows_nothing() {
        let of = |value: u8| image::RgbImage::from_pixel(4, 4, image::Rgb([value; 3]));
        assert!(is_dark(&of(0)) && is_dark(&of(8)));
        assert!(!is_dark(&of(40)));
        // White text on black does show something.
        let mut text = of(0);
        text.put_pixel(1, 1, image::Rgb([255; 3]));
        assert!(!is_dark(&text));
    }
}
