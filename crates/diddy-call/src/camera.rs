//! Native camera capture. Capture and JPEG decoding use the OS camera APIs
//! and a Rust decoder, so the app does not need a separate multimedia runtime.

use std::io::Cursor;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use camera::{
    CameraError, CameraErrorKind, CameraSystem, Capture, CaptureFormat, CaptureRequest, ColorInfo,
    ColorMatrix, ColorRange, ConversionRequest, DeviceId, DeviceSelector, FrameLayout, PixelFormat,
    RgbConverter,
};
use diddy_rtc::media::{I420Buffer, VideoFrame, VideoRotation};
use image::{ImageFormat, ImageReader, Limits};
use livekit::webrtc::native::yuv_helper;

use crate::failure::CallFailure;
use crate::view::MediaDevice;

const FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SOURCE_DIMENSION: u32 = 4096;

pub async fn list_devices() -> Result<Vec<MediaDevice>> {
    let devices = CameraSystem::new()
        .devices()
        .await
        .context(CallFailure::CameraList)?;
    #[cfg(target_os = "ios")]
    let devices = phone::ordered(devices);
    Ok(devices
        .into_iter()
        .map(|device| MediaDevice {
            id: device.id.to_persistent_string(),
            name: device.name,
        })
        .collect())
}

/// Only called when the user turns video on. Enumeration never prompts.
pub async fn request_permission() -> Result<()> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use camera::{BackendId, PermissionStatus};

        // `camera-rs` would wait for the answer on the thread that asks.
        static QUESTION: permission::Question = permission::Question::new();
        let granted = match CameraSystem::new().permission_status(&BackendId::AV_FOUNDATION)? {
            PermissionStatus::Authorized => true,
            PermissionStatus::NotDetermined => QUESTION.ask(permission::system).await,
            _ => false,
        };
        ensure!(granted, CallFailure::CameraPermission);
    }
    Ok(())
}

/// The message for a camera that would not start. A missing camera gets its
/// own wording; other failures keep the backend's reason after the prefix.
fn start_error(error: CameraError) -> anyhow::Error {
    if error.kind() == CameraErrorKind::DeviceNotFound {
        CallFailure::NoCamera.into()
    } else {
        anyhow::Error::new(error).context(CallFailure::CameraStart)
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", test))]
mod permission;
#[cfg(any(target_os = "ios", test))]
mod phone;
#[cfg(target_os = "ios")]
pub use phone::{Held, set_held};

pub struct CameraInput {
    #[cfg(target_os = "ios")]
    front: bool,
    capture: Capture,
    converter: Converter,
    started: Instant,
}

impl CameraInput {
    pub async fn open(id: Option<&str>) -> Result<Self> {
        let selector = match id {
            Some(id) => {
                DeviceSelector::Id(DeviceId::parse(id).context(CallFailure::CameraSelection)?)
            }
            #[cfg(target_os = "ios")]
            None => {
                let id = phone::default_camera(list_devices().await?)?;
                DeviceSelector::Id(DeviceId::parse(&id).context(CallFailure::CameraSelection)?)
            }
            #[cfg(not(target_os = "ios"))]
            None => DeviceSelector::Default,
        };
        let request = CaptureRequest::builder()
            .preferred_resolution(640, 480)
            .preferred_formats([
                CaptureFormat::Nv12,
                CaptureFormat::Yuyv,
                CaptureFormat::Uyvy,
                CaptureFormat::Mjpeg,
                CaptureFormat::Rgb8,
                CaptureFormat::Gray8,
            ])
            .startup_timeout(FRAME_TIMEOUT)
            .build()?;
        let capture = CameraSystem::new()
            .capture(selector)
            .request(request)
            .start()
            .await
            .map_err(start_error)?;
        Ok(Self {
            #[cfg(target_os = "ios")]
            front: capture.session().device().facing == camera::CameraFacing::Front,
            capture,
            converter: Converter::default(),
            started: Instant::now(),
        })
    }

    pub async fn next_frame(&mut self) -> Result<VideoFrame> {
        let next = async {
            loop {
                let frame = self.capture.next_frame().await?;
                match self.converter.convert(frame.layout(), frame.bytes()) {
                    Ok(mut frame) => {
                        #[cfg(target_os = "ios")]
                        {
                            frame.rotation = phone::turn(phone::held(), self.front);
                        }
                        frame.timestamp_us = i64::try_from(self.started.elapsed().as_micros())?;
                        return Ok(frame);
                    }
                    Err(err) => tracing::debug!("dropping unusable camera frame: {err:#}"),
                }
            }
        };
        crate::away::wait(next, crate::away::follow(), FRAME_TIMEOUT)
            .await
            .context(CallFailure::CameraVideo)?
    }

    pub async fn close(&self) {
        if let Err(err) = self.capture.close().await {
            tracing::debug!("closing camera capture failed: {err:#}");
        }
    }
}

#[derive(Default)]
struct Converter {
    raw: RgbConverter,
    rgb: Vec<u8>,
    rgba: Vec<u8>,
}

impl Converter {
    fn convert(&mut self, layout: &FrameLayout, data: &[u8]) -> Result<VideoFrame> {
        let (width, height) = (layout.width, layout.height);
        ensure!(
            (1..=MAX_SOURCE_DIMENSION).contains(&width)
                && (1..=MAX_SOURCE_DIMENSION).contains(&height),
            "invalid camera frame size"
        );

        // Keep the encoder size bounded even when a device ignores the preferred mode.
        let step = width.div_ceil(1280).max(height.div_ceil(720));
        let (out_w, out_h) = (width.div_ceil(step), height.div_ceil(step));
        let rgb = if layout.format == PixelFormat::Mjpeg {
            self.rgb = decode_jpeg(data, width, height, out_w, out_h)?;
            &self.rgb
        } else {
            // Some USB cameras omit the colour metadata. Use the usual
            // limited-range BT.601 for SD formats when the driver gives no hint.
            let color = ColorInfo {
                matrix: if layout.color.matrix == ColorMatrix::Unknown {
                    ColorMatrix::Bt601
                } else {
                    layout.color.matrix
                },
                range: if layout.color.range == ColorRange::Unknown {
                    ColorRange::Limited
                } else {
                    layout.color.range
                },
                ..layout.color
            };
            let request = ConversionRequest::new(out_w, out_h)?.with_color(color);
            self.rgb.resize(request.output_len()?, 0);
            self.raw
                .convert_layout_into(layout, data, request, &mut self.rgb)?;
            &self.rgb
        };

        self.rgba.clear();
        self.rgba.reserve((out_w * out_h * 4) as usize);
        for [r, g, b] in rgb.as_chunks::<3>().0 {
            self.rgba.extend_from_slice(&[*r, *g, *b, 255]);
        }
        let mut frame = rgba_to_i420(&self.rgba, out_w, out_h)?;
        frame.rotation = match layout.orientation.rotation_degrees {
            90 => VideoRotation::Deg90,
            180 => VideoRotation::Deg180,
            270 => VideoRotation::Deg270,
            _ => VideoRotation::Deg0,
        };
        Ok(frame)
    }
}

fn decode_jpeg(data: &[u8], width: u32, height: u32, out_w: u32, out_h: u32) -> Result<Vec<u8>> {
    let mut reader = ImageReader::with_format(Cursor::new(data), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    reader.limits(limits);
    let image = reader.decode()?;
    ensure!(
        (image.width(), image.height()) == (width, height),
        "unexpected MJPEG frame size"
    );
    let rgb = image.into_rgb8();
    if (out_w, out_h) == (width, height) {
        Ok(rgb.into_raw())
    } else {
        Ok(
            image::imageops::resize(&rgb, out_w, out_h, image::imageops::FilterType::Triangle)
                .into_raw(),
        )
    }
}

/// libyuv calls RGBA bytes ABGR on little-endian hosts.
fn rgba_to_i420(rgba: &[u8], width: u32, height: u32) -> Result<VideoFrame> {
    ensure!(
        (1..=1280).contains(&width)
            && (1..=720).contains(&height)
            && rgba.len() == (width * height * 4) as usize,
        "invalid RGBA frame"
    );
    let chroma_w = width.div_ceil(2);
    let chroma_h = height.div_ceil(2);
    let mut data_y = vec![0; (width * height) as usize];
    let mut data_u = vec![0; (chroma_w * chroma_h) as usize];
    let mut data_v = vec![0; (chroma_w * chroma_h) as usize];
    yuv_helper::abgr_to_i420(
        rgba,
        width * 4,
        &mut data_y,
        width,
        &mut data_u,
        chroma_w,
        &mut data_v,
        chroma_w,
        width as i32,
        height as i32,
    );
    Ok(VideoFrame {
        buffer: I420Buffer {
            width,
            height,
            data_y,
            stride_y: width,
            data_u,
            stride_u: chroma_w,
            data_v,
            stride_v: chroma_w,
        },
        rotation: VideoRotation::Deg0,
        timestamp_us: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use camera::{Orientation, PlaneLayout};

    #[test]
    fn a_missing_camera_says_so_and_other_failures_keep_their_reason() {
        let missing = start_error(CameraError::device_not_found("Default".into()));
        assert_eq!(format!("{missing:#}"), "No camera found.");

        let busy = start_error(CameraError::device_busy("in use".into()));
        let text = format!("{busy:#}");
        assert!(text.starts_with("Could not start the camera: "), "{text}");
        assert!(!text.contains(".:"), "{text}");
    }

    #[test]
    fn converts_odd_sized_rgba_without_swapping_red_and_blue() {
        let frame = rgba_to_i420(&[255, 0, 0, 255].repeat(9), 3, 3).unwrap();
        assert_eq!(frame.buffer.data_y, [82; 9]);
        assert_eq!(frame.buffer.stride_u, 2);
        assert!(frame.buffer.data_u.iter().all(|u| *u < 95));
        assert!(frame.buffer.data_v.iter().all(|v| *v > 230));
        assert!(rgba_to_i420(&[0; 8], 3, 3).is_err());
    }

    #[test]
    fn converts_padded_nv12_with_missing_color_metadata() {
        let layout = FrameLayout {
            width: 2,
            height: 2,
            format: PixelFormat::Nv12,
            planes: vec![
                PlaneLayout {
                    offset: 0,
                    length: 8,
                    row_stride: 4,
                    pixel_stride: 1,
                },
                PlaneLayout {
                    offset: 8,
                    length: 4,
                    row_stride: 4,
                    pixel_stride: 2,
                },
            ],
            color: ColorInfo::default(),
            orientation: Orientation::default(),
            bottom_up: false,
        };
        let data = [235, 235, 0, 0, 16, 16, 0, 0, 128, 128, 0, 0];
        let frame = Converter::default().convert(&layout, &data).unwrap();
        assert_eq!(frame.buffer.data_y, [235, 235, 16, 16]);
        assert_eq!(frame.buffer.data_u, [128]);
        assert_eq!(frame.buffer.data_v, [128]);
        assert!(Converter::default().convert(&layout, &data[..8]).is_err());
    }
}
