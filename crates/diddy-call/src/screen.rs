//! Screen and window sharing through libwebrtc's desktop capturer
//! (X11 and PipeWire portal on Linux, ScreenCaptureKit/CoreGraphics on macOS,
//! DXGI/GDI on Windows).
//!
//! The capturer is polled on its own thread; each frame is converted to I420
//! and pushed into the published track.
//!
//! On Wayland the capturer asks xdg-desktop-portal for a screen over GDBus,
//! whose replies arrive only while a GLib main loop runs. Diddy has none of its
//! own, so libwebrtc runs one for the capturer (livekit's `glib-main-loop`
//! feature); without it the portal's picker never appeared and sharing did
//! nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use diddy_rtc::media::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::video_frame::I420Buffer as NativeI420Buffer;

use crate::encoder_demand::{self, Watchers};
use crate::rtc::livekit::LocalTrack;
use crate::share_quality::share_frame_size;
#[cfg(any(target_os = "ios", feature = "test-control"))]
use crate::share_quality::share_interval;
use crate::view::{FrameSlot, ShareSource};

/// Memory measurement against a real server (Linux only: reads `/proc`).
#[cfg(all(test, target_os = "linux"))]
mod live_bench;

/// The computers' own recording. A phone has an extension for it, see `broadcast`.
#[cfg(not(target_os = "ios"))]
mod desktop;
#[cfg(not(target_os = "ios"))]
pub use desktop::{list_sources, share_choices, share_preview};

/// A phone only has its own screen.
#[cfg(target_os = "ios")]
pub fn list_sources() -> Vec<ShareSource> {
    Vec::new()
}

/// The system of a phone asks by itself.
#[cfg(target_os = "ios")]
pub fn share_choices() -> Option<Vec<ShareSource>> {
    None
}

#[cfg(target_os = "ios")]
pub fn share_preview(_source: &ShareSource) -> Option<crate::view::VideoFrame> {
    None
}

/// Converts a captured BGRA frame (what libyuv calls ARGB on little-endian
/// machines) to the I420 the SDK publishes, scaled down when the screen is
/// larger than a share publishes (see [`share_frame_size`]).
pub(crate) fn to_i420(data: &[u8], width: u32, height: u32, stride: u32) -> Option<VideoFrame> {
    if width == 0 || height == 0 || stride < width * 4 {
        return None;
    }
    let needed = stride as usize * (height as usize - 1) + width as usize * 4;
    if data.len() < needed {
        return None;
    }
    let (out_width, out_height) = share_frame_size(width, height)?;
    if (out_width, out_height) != (width, height) {
        return Some(to_scaled_i420(
            data, width, height, stride, out_width, out_height,
        ));
    }
    let chroma_w = width.div_ceil(2);
    let chroma_h = height.div_ceil(2);
    let mut y = vec![0_u8; (width * height) as usize];
    let mut u = vec![0_u8; (chroma_w * chroma_h) as usize];
    let mut v = vec![0_u8; (chroma_w * chroma_h) as usize];
    yuv_helper::argb_to_i420(
        data,
        stride,
        &mut y,
        width,
        &mut u,
        chroma_w,
        &mut v,
        chroma_w,
        width as i32,
        height as i32,
    );
    Some(VideoFrame {
        buffer: I420Buffer {
            width,
            height,
            data_y: y,
            stride_y: width,
            data_u: u,
            stride_u: chroma_w,
            data_v: v,
            stride_v: chroma_w,
        },
        rotation: VideoRotation::Deg0,
        timestamp_us: 0,
    })
}

/// [`to_i420`] for a frame that has to shrink: libwebrtc's filtered scaler
/// keeps small text legible, which dropping pixels would not.
fn to_scaled_i420(
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    out_width: u32,
    out_height: u32,
) -> VideoFrame {
    let mut full = NativeI420Buffer::new(width, height);
    let (stride_y, stride_u, stride_v) = full.strides();
    {
        let (y, u, v) = full.data_mut();
        yuv_helper::argb_to_i420(
            data,
            stride,
            y,
            stride_y,
            u,
            stride_u,
            v,
            stride_v,
            width as i32,
            height as i32,
        );
    }
    let scaled = full.scale(out_width as i32, out_height as i32);
    VideoFrame {
        buffer: crate::rtc::livekit::frames::copy_out(&scaled),
        rotation: VideoRotation::Deg0,
        timestamp_us: 0,
    }
}

/// A running capture. Dropping it stops the thread.
pub struct ScreenCapture {
    pub preview: FrameSlot,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Fires when capturing failed for good: the portal's picker was
    /// cancelled or refused, or the screen went away.
    failed: tokio::sync::oneshot::Receiver<()>,
    /// The sound that comes with the pictures, from a phone.
    sound: Option<async_channel::Receiver<Vec<i16>>>,
}

impl ScreenCapture {
    /// Starts capturing `source` (the default screen, or the choice made in the
    /// system's own picker on Wayland and macOS 14, when `None`) into `track`.
    /// Resolves once the capturer is up or failed to start. `interval` is the
    /// time between two captures.
    #[cfg(not(target_os = "ios"))]
    pub async fn start(
        track: Arc<dyn LocalTrack>,
        source: Option<ShareSource>,
        interval: Duration,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (failed_tx, failed) = tokio::sync::oneshot::channel();
        let preview = FrameSlot::new();
        let slot = preview.clone();
        let thread_stop = stop.clone();
        let watchers = Watchers::follow(track.clone());
        let sender = FrameSender::new(track, interval);
        let thread = std::thread::Builder::new()
            .name("diddy-screen-capture".into())
            .spawn(move || {
                desktop::capture_loop(
                    sender,
                    source,
                    slot,
                    thread_stop,
                    ready_tx,
                    failed_tx,
                    &watchers,
                )
            })
            .context("could not start the capture thread")?;
        let capture = Self {
            preview,
            stop,
            thread: Some(thread),
            failed,
            sound: None,
        };
        match ready_rx.await {
            Ok(Ok(())) => {
                tracing::info!("screen share started");
                Ok(capture)
            }
            Ok(Err(failure)) => anyhow::bail!(failure),
            Err(_) => anyhow::bail!("the capture thread stopped unexpectedly"),
        }
    }

    /// Shares the screen of this phone: waits for the extension that records it, which the user
    /// starts in a dialog of the system.
    #[cfg(any(target_os = "ios", feature = "test-control"))]
    pub fn of_this_phone(track: Arc<dyn LocalTrack>) -> Result<Self> {
        let listener = crate::broadcast::listen()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (failed_tx, failed) = tokio::sync::oneshot::channel();
        let (sound_tx, sound) = async_channel::bounded(20);
        let preview = FrameSlot::new();
        let (slot, thread_stop) = (preview.clone(), stop.clone());
        let watchers = Watchers::follow(track.clone());
        let thread = std::thread::Builder::new()
            .name("diddy-screen-of-phone".into())
            .spawn(move || {
                let share = crate::broadcast::Share {
                    sender: &FrameSender::new(track, share_interval(false)),
                    preview: &slot,
                    watchers: &watchers,
                    sound: sound_tx,
                    stop: &thread_stop,
                };
                if !crate::broadcast::run(listener, &share) {
                    let _ = failed_tx.send(());
                }
            })
            .context("could not start the capture thread")?;
        Ok(Self {
            preview,
            stop,
            thread: Some(thread),
            failed,
            sound: Some(sound),
        })
    }

    /// The sound that comes with the pictures, if it does.
    pub fn sound(&self) -> Option<async_channel::Receiver<Vec<i16>>> {
        self.sound.clone()
    }

    /// Resolves once capturing failed for good; never while it runs or after
    /// it was stopped on purpose.
    pub async fn failed(&mut self) {
        if (&mut self.failed).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Gives captured frames to the published track.
pub(crate) struct FrameSender {
    track: Arc<dyn LocalTrack>,
    started: Instant,
    /// The time between two frames.
    interval: Duration,
    /// The last full frame sent, in small, and when it was handed to libwebrtc.
    last: Mutex<Option<(VideoFrame, Instant)>>,
}

/// How long to wait after the last full frame before sending a miniature:
/// libwebrtc's frame-rate limiter drops a miniature that arrives sooner than
/// one frame interval after the previous picture.
fn miniature_wait(elapsed_since_last: Duration, frame_interval: Duration) -> Duration {
    (frame_interval + encoder_demand::PAUSE).saturating_sub(elapsed_since_last)
}

impl FrameSender {
    pub(crate) fn new(track: Arc<dyn LocalTrack>, interval: Duration) -> Self {
        Self {
            track,
            interval,
            started: Instant::now(),
            last: Mutex::new(None),
        }
    }

    /// Whether the track took the frame.
    pub(crate) fn send(&self, mut video: VideoFrame) -> bool {
        let now = Instant::now();
        video.timestamp_us = i64::try_from(self.started.elapsed().as_micros()).unwrap_or(0);
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((encoder_demand::miniature(&video), now));
        self.track
            .capture_video(video)
            // The track is gone (we left); the loop ends with `stop`.
            .inspect_err(|err| tracing::debug!("screen frame rejected: {err}"))
            .is_ok()
    }

    /// Makes the encoder let go of its buffers (see [`encoder_demand`]).
    pub(crate) fn send_miniature(&self) {
        let last = self
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((mut video, sent_at)) = last {
            let wait = miniature_wait(sent_at.elapsed(), self.interval);
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
            video.timestamp_us = i64::try_from(self.started.elapsed().as_micros()).unwrap_or(0);
            let _ = self
                .track
                .capture_video(video)
                .inspect_err(|err| tracing::debug!("miniature screen frame rejected: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn miniature_waits_for_full_frame_interval_plus_pause() {
        let interval = Duration::from_millis(66);
        let expected = interval + encoder_demand::PAUSE;
        assert_eq!(miniature_wait(Duration::ZERO, interval), expected);
        assert_eq!(
            miniature_wait(Duration::from_millis(20), interval),
            expected - Duration::from_millis(20)
        );
        assert_eq!(miniature_wait(expected, interval), Duration::ZERO);
        assert_eq!(
            miniature_wait(expected + Duration::from_millis(50), interval),
            Duration::ZERO
        );
    }
}
