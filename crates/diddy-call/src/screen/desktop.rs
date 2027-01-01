//! Recording the screen or a window of a computer, on the capture thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use livekit::webrtc::desktop_capturer::{
    CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
};
use tracing::warn;

use super::{FrameSender, to_i420};
use crate::CallFailure;
use crate::encoder_demand::{self, EncoderDemand, Send, Watchers};
use crate::share_quality::next_capture;
use crate::view::{FrameSlot, ShareSource, VideoFrame};

/// How wide the picture of a screen to choose from is at most.
const PREVIEW_WIDTH: u32 = 320;
/// How often the capturer is asked for that picture: its first answers may be that it has none yet.
const PREVIEW_TRIES: u32 = 10;
const PREVIEW_PAUSE: Duration = Duration::from_millis(50);

fn uses_portal() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn screen_source_type() -> DesktopCaptureSourceType {
    #[cfg(target_os = "linux")]
    {
        // Wayland cannot list screens; the capturer shows the desktop portal's
        // picker instead.
        if uses_portal() {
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

/// The capturer that has the system's picker of macOS 14 and later offer windows as well as
/// screens. There is none on older systems.
#[cfg(target_os = "macos")]
fn system_picker() -> Option<DesktopCapturer> {
    capturer(DesktopCaptureSourceType::Generic)
}

#[cfg(not(target_os = "macos"))]
fn system_picker() -> Option<DesktopCapturer> {
    None
}

/// The capturer for `requested`, or the one for whatever is shared when nothing is.
fn capturer_for(requested: Option<&ShareSource>) -> Option<DesktopCapturer> {
    match requested {
        Some(source) if source.is_window => capturer(DesktopCaptureSourceType::Window),
        Some(_) => capturer(screen_source_type()),
        None => system_picker().or_else(|| capturer(screen_source_type())),
    }
}

/// Whether the system has the user choose what to share, whatever we ask for: the desktop portal
/// on Wayland and the picker of macOS 14 and later.
fn system_asks() -> bool {
    uses_portal() || system_picker().is_some()
}

/// What to choose from when sharing, or `None` where the system has the user choose itself.
pub fn share_choices() -> Option<Vec<ShareSource>> {
    (!system_asks()).then(list_sources)
}

/// A small picture of the screen `source` as it is now, to tell the screens apart. `None` for a
/// window, where the system asks, and if the screen gives no picture in time.
pub fn share_preview(source: &ShareSource) -> Option<VideoFrame> {
    if source.is_window || system_asks() {
        return None;
    }
    let screen = source.id;
    // A thread of its own, as the share has: the capturer of Windows sets its thread up for itself.
    std::thread::Builder::new()
        .name("diddy-share-preview".into())
        .spawn(move || first_picture(screen))
        .ok()?
        .join()
        .ok()?
}

fn first_picture(screen: u64) -> Option<VideoFrame> {
    let mut capturer = capturer(screen_source_type())?;
    let source = capturer
        .get_source_list()
        .into_iter()
        .find(|source| source.id() == screen)?;
    let picture = Arc::new(Mutex::new(None::<VideoFrame>));
    let taken = picture.clone();
    capturer.start_capture(Some(source), move |result| {
        if let Ok(frame) = result {
            let width = u32::try_from(frame.width()).unwrap_or(0);
            let height = u32::try_from(frame.height()).unwrap_or(0);
            *taken.lock().unwrap_or_else(PoisonError::into_inner) = crate::video::bgra_subsample(
                frame.data(),
                width,
                height,
                frame.stride(),
                PREVIEW_WIDTH,
            );
        }
    });
    for _ in 0..PREVIEW_TRIES {
        capturer.capture_frame();
        let found = picture
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if found.is_some() {
            return found;
        }
        std::thread::sleep(PREVIEW_PAUSE);
    }
    None
}

/// Whether libwebrtc may be asked for windows. On X11 it finds them by the mark that window
/// managers put on them. Where there never was one, the X server does not know the name of that
/// mark, and asking for it nevertheless is an error for which Xlib ends the whole process.
fn windows_can_be_listed() -> bool {
    #[cfg(target_os = "linux")]
    if !uses_portal() {
        use x11rb::protocol::xproto::ConnectionExt as _;
        let mark = x11rb::connect(None).ok().and_then(|(connection, _)| {
            let known = connection.intern_atom(true, b"WM_STATE").ok()?;
            Some(known.reply().ok()?.atom)
        });
        return mark.is_some_and(|atom| atom != x11rb::NONE);
    }
    true
}

/// Screens and (where the platform lists them) windows.
///
/// On Windows our own windows are missing on purpose: webrtc-sys turns off their enumeration, as
/// asking them for their titles from another thread can deadlock.
pub fn list_sources() -> Vec<ShareSource> {
    let mut sources = Vec::new();
    let windows = windows_can_be_listed().then_some((DesktopCaptureSourceType::Window, true));
    for (kind, is_window) in std::iter::once((screen_source_type(), false)).chain(windows) {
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

fn missing_source(requested: bool, selected: bool, portal: bool) -> bool {
    // The portal chooses at capture time and assigns IDs per capturer.
    requested && !selected && !portal
}

pub(super) fn capture_loop(
    sender: FrameSender,
    requested: Option<ShareSource>,
    preview: FrameSlot,
    stop: Arc<AtomicBool>,
    ready: tokio::sync::oneshot::Sender<Result<(), CallFailure>>,
    failed_tx: tokio::sync::oneshot::Sender<()>,
    watchers: &Watchers,
) {
    let Some(mut capturer) = capturer_for(requested.as_ref()) else {
        let _ = ready.send(Err(CallFailure::ScreenCaptureUnavailable));
        return;
    };

    let sources = capturer.get_source_list();
    let selected = match &requested {
        Some(wanted) => sources.into_iter().find(|s| s.id() == wanted.id),
        None => sources.into_iter().next(),
    };

    if missing_source(requested.is_some(), selected.is_some(), uses_portal()) {
        let _ = ready.send(Err(CallFailure::ShareSourceGone));
        return;
    }
    let failed = Arc::new(AtomicBool::new(false));
    let failed_in_callback = failed.clone();
    let sender = Arc::new(sender);
    // Off while nobody watches and frames are only captured for the preview.
    let sending = Arc::new(AtomicBool::new(false));
    let (callback_sender, callback_preview) = (sender.clone(), preview.clone());
    let sends = sending.clone();
    capturer.start_capture(selected, move |result| match result {
        Ok(frame) => {
            let (sender, preview) = (&callback_sender, &callback_preview);
            let width = u32::try_from(frame.width()).unwrap_or(0);
            let height = u32::try_from(frame.height()).unwrap_or(0);
            let sent = !sends.load(Ordering::Relaxed)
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
    let mut due = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if failed.load(Ordering::Relaxed) {
            warn!("screen capture failed permanently (picker cancelled or capture refused)");
            let _ = failed_tx.send(());
            break;
        }
        let send = demand.next(watchers.any());
        sending.store(send == Send::Picture, Ordering::Relaxed);
        if send == Send::Miniature {
            sender.send_miniature();
        } else if send == Send::Picture || preview.requested() {
            capturer.capture_frame();
        }
        let (wait, next) = next_capture(due, Instant::now(), sender.interval);
        due = next;
        std::thread::sleep(wait);
    }
    // Stop sending and tear down the platform capturer BEFORE sending the
    // miniature so an async PipeWire / ScreenCaptureKit callback cannot push
    // a full-size frame after it and reallocate the ~130 MB VP8 encoder.
    sending.store(false, Ordering::Release);
    drop(capturer);
    if demand.stop() == Send::Miniature {
        sender.send_miniature();
        // Give libwebrtc's async encoder thread a moment to ingest the
        // miniature before the track is unpublished.
        std::thread::sleep(encoder_demand::PAUSE);
    }
}

#[test]
fn vanished_choice_never_selects_the_default_desktop() {
    assert!(missing_source(true, false, false));
    assert!(!missing_source(true, false, true));
    assert!(!missing_source(false, false, false));
    assert!(!missing_source(true, true, false));
}
