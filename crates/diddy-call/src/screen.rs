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

use anyhow::{Context, Result, bail};
use livekit::webrtc::desktop_capturer::{
    CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::video_frame::I420Buffer as NativeI420Buffer;
use matrix_rtc_transport::{I420Buffer, LocalTrackHandle, VideoFrame, VideoRotation};
use tracing::{info, warn};

use crate::encoder_demand::{self, EncoderDemand, Send, Watchers};
use crate::share_quality::{SHARE_FPS, share_frame_size};
use crate::view::{FrameSlot, ShareSource};

/// Memory measurement against a real server (Linux only: reads `/proc`).
#[cfg(all(test, target_os = "linux"))]
mod live_bench;

/// The time between two captures: [`SHARE_FPS`] frames per second keep text
/// readable and the encoder load low.
const CAPTURE_INTERVAL: Duration = Duration::from_millis(1000 / SHARE_FPS as u64);

fn screen_source_type() -> DesktopCaptureSourceType {
    #[cfg(target_os = "linux")]
    {
        // Wayland cannot list screens; the capturer shows the desktop portal's
        // picker instead.
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return DesktopCaptureSourceType::Generic;
        }
    }
    DesktopCaptureSourceType::Screen
}

fn capturer(kind: DesktopCaptureSourceType) -> Option<DesktopCapturer> {
    let mut options = DesktopCapturerOptions::new(kind);
    options.set_include_cursor(true);
    DesktopCapturer::new(options)
}

/// Screens and (where the platform lists them) windows.
pub fn list_sources() -> Vec<ShareSource> {
    let mut sources = Vec::new();
    for (kind, is_window) in [
        (screen_source_type(), false),
        (DesktopCaptureSourceType::Window, true),
    ] {
        if let Some(capturer) = capturer(kind) {
            sources.extend(
                capturer
                    .get_source_list()
                    .into_iter()
                    .map(|source| ShareSource {
                        id: source.id(),
                        title: source.title(),
                        is_window,
                    }),
            );
        }
    }
    sources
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
    let (stride_y, stride_u, stride_v) = scaled.strides();
    let (y, u, v) = scaled.data();
    VideoFrame {
        buffer: I420Buffer {
            width: out_width,
            height: out_height,
            data_y: y.to_vec(),
            stride_y,
            data_u: u.to_vec(),
            stride_u,
            data_v: v.to_vec(),
            stride_v,
        },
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
    /// Starts capturing `source` (the default screen, or the portal's choice
    /// on Wayland, when `None`) into `track`. Resolves once the capturer is up
    /// or failed to start.
    pub async fn start(
        track: Arc<dyn LocalTrackHandle>,
        source: Option<ShareSource>,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (failed_tx, failed) = tokio::sync::oneshot::channel();
        let preview = FrameSlot::new();
        let slot = preview.clone();
        let thread_stop = stop.clone();
        let watchers = Watchers::follow(track.clone());
        let thread = std::thread::Builder::new()
            .name("diddy-screen-capture".into())
            .spawn(move || {
                capture_loop(
                    track,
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
                info!("screen share started");
                Ok(capture)
            }
            Ok(Err(message)) => bail!(message),
            Err(_) => bail!("the capture thread stopped unexpectedly"),
        }
    }

    /// Shares the screen of this phone: waits for the extension that records it, which the user
    /// starts in a dialog of the system.
    #[cfg(any(target_os = "ios", feature = "test-control"))]
    pub fn of_this_phone(track: Arc<dyn LocalTrackHandle>) -> Result<Self> {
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
                    sender: &FrameSender::new(track),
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
    track: Arc<dyn LocalTrackHandle>,
    started: Instant,
    /// Off while nobody watches and frames are only captured for the preview.
    sending: AtomicBool,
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
    pub(crate) fn new(track: Arc<dyn LocalTrackHandle>) -> Self {
        Self {
            track,
            started: Instant::now(),
            sending: AtomicBool::new(false),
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
            let wait = miniature_wait(sent_at.elapsed(), CAPTURE_INTERVAL);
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

fn capture_loop(
    track: Arc<dyn LocalTrackHandle>,
    requested: Option<ShareSource>,
    preview: FrameSlot,
    stop: Arc<AtomicBool>,
    ready: tokio::sync::oneshot::Sender<Result<(), String>>,
    failed_tx: tokio::sync::oneshot::Sender<()>,
    watchers: &Watchers,
) {
    let kind = match &requested {
        Some(source) if source.is_window => DesktopCaptureSourceType::Window,
        _ => screen_source_type(),
    };
    let Some(mut capturer) = capturer(kind) else {
        let _ = ready.send(Err(
            "Screen capture is not available here (missing permission or display server support)."
                .into(),
        ));
        return;
    };

    let sources = capturer.get_source_list();
    let selected = match &requested {
        Some(wanted) => sources.into_iter().find(|s| s.id() == wanted.id),
        None => sources.into_iter().next(),
    };

    let failed = Arc::new(AtomicBool::new(false));
    let failed_in_callback = failed.clone();
    let sender = Arc::new(FrameSender::new(track));
    let (callback_sender, callback_preview) = (sender.clone(), preview.clone());
    capturer.start_capture(selected, move |result| match result {
        Ok(frame) => {
            let (sender, preview) = (&callback_sender, &callback_preview);
            let width = u32::try_from(frame.width()).unwrap_or(0);
            let height = u32::try_from(frame.height()).unwrap_or(0);
            let sent = !sender.sending.load(Ordering::Relaxed)
                || to_i420(frame.data(), width, height, frame.stride())
                    .is_some_and(|video| sender.send(video));
            if sent
                && preview.requested()
                && let Some(image) =
                    crate::video::bgra_subsample(frame.data(), width, height, frame.stride(), 640)
            {
                preview.publish(image);
            }
        }
        Err(CaptureError::Temporary) => {}
        Err(CaptureError::Permanent) => failed_in_callback.store(true, Ordering::Relaxed),
    });
    let _ = ready.send(Ok(()));

    let mut demand = EncoderDemand::default();
    while !stop.load(Ordering::Relaxed) {
        if failed.load(Ordering::Relaxed) {
            warn!("screen capture failed permanently (picker cancelled or capture refused)");
            let _ = failed_tx.send(());
            break;
        }
        let send = demand.next(watchers.any());
        sender
            .sending
            .store(send == Send::Picture, Ordering::Relaxed);
        if send == Send::Miniature {
            sender.send_miniature();
        } else if send == Send::Picture || preview.requested() {
            capturer.capture_frame();
        }
        std::thread::sleep(CAPTURE_INTERVAL);
    }
    // Stop sending and tear down the platform capturer BEFORE sending the
    // miniature so an async PipeWire / ScreenCaptureKit callback cannot push
    // a full-size frame after it and reallocate the ~130 MB VP8 encoder.
    sender.sending.store(false, Ordering::Release);
    drop(capturer);
    if demand.stop() == Send::Miniature {
        sender.send_miniature();
        // Give libwebrtc's async encoder thread a moment to ingest the
        // miniature before the track is unpublished.
        std::thread::sleep(encoder_demand::PAUSE);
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
