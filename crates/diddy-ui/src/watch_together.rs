//! Watch together (#89) in the app: the backend's handle for the call we are in, and where its
//! player page is shown. The rules are in `watch_together_model`; the backend is
//! `diddy_core::watch_together`, which serves the page and drives it, so all the UI does is
//! show the page and drive the handle.
//!
//! There is one handle per call. It is created when the call is up, told who is in the call
//! (own device included) and the settings of this device, and dropped when the call ends or
//! the account or room changes. Where the page is shown depends on the platform: in a child
//! webview of the call view on macOS and Windows, in the browser on Linux (and anywhere the
//! webview cannot be created).

use std::sync::atomic::{AtomicBool, Ordering};

use diddy_core::watch_together::{
    QualityChoice, WatchPrefs, WatchSnapshot, WatchTogether, watch_url,
};
use gpui::{App, BorrowAppContext as _, Bounds, Global, Pixels, Task, Window};

use crate::settings;
use crate::state::AppState;
use crate::watch_together_model::{
    self as model, NOT_A_LINK, PlayerShown, Presentation, browser_session_to_open,
    embedding_available, presentation, webview_rect, webview_visible,
};

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[path = "watch_embed_wry.rs"]
mod embed;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[path = "watch_embed_none.rs"]
mod embed;

/// Something that GPUI draws over the stage was rendered in this frame (a menu, a dialog, ...).
/// A native webview would draw above it, so it is hidden meanwhile. Cleared at the start of
/// every frame by the workspace, set by whatever draws such an overlay while the frame's
/// elements are built, and read when the player area is painted.
static COVERED: AtomicBool = AtomicBool::new(false);

/// The player area was painted in this frame (see [`end_frame`]).
static PLACED: AtomicBool = AtomicBool::new(false);

/// The workspace calls this first thing in every frame.
pub(crate) fn begin_frame() {
    COVERED.store(false, Ordering::Relaxed);
    PLACED.store(false, Ordering::Relaxed);
}

/// Painted after everything else of the workspace: a frame without the player area takes the
/// webview off the screen, whatever removed the area (a view that forgot [`hide_player`]).
pub(crate) fn end_frame(cx: &mut App) {
    if !PLACED.load(Ordering::Relaxed) {
        hide_player(cx);
    }
}

/// Marks that an overlay is drawn over the window in this frame.
pub(crate) fn cover() {
    COVERED.store(true, Ordering::Relaxed);
}

struct Call {
    account: String,
    room: String,
    handle: WatchTogether,
    devices: Vec<(String, String)>,
    prefs: WatchPrefs,
    /// The session whose page was opened in the browser.
    opened: Option<String>,
    _listener: Task<()>,
}

#[derive(Default)]
struct Watch {
    call: Option<Call>,
    /// Starting the handle failed for this room; do not retry on every change of the state.
    failed_room: Option<String>,
    embed: embed::Embedded,
    /// The webview could not be created: the browser takes over for this call.
    embed_failed: bool,
}

impl Global for Watch {}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Watch::default());
    cx.observe(&AppState::global(cx), |_, cx| sync(cx)).detach();
    cx.observe(&settings::store(cx), |_, cx| sync(cx)).detach();
}

/// Brings the handle in line with the call we are in and the settings.
fn sync(cx: &mut App) {
    let (core, live) = {
        let state = AppState::global(cx);
        let state = state.read(cx);
        let live = state
            .calls
            .session
            .as_ref()
            .filter(|_| state.calls.live_audio().is_some())
            .map(|session| {
                (
                    session.room_id.clone(),
                    model::call_devices(&session.participants),
                )
            });
        (state.core().clone(), live)
    };
    let prefs = WatchPrefs::from_settings(&settings::current(cx));
    let (room, devices) = match live {
        Some((room, devices)) => (Some(room), devices),
        None => (None, Vec::new()),
    };
    cx.update_global::<Watch, _>(|watch, cx| {
        if watch
            .call
            .as_ref()
            .is_some_and(|c| Some(&c.room) != room.as_ref() || c.account != core.account_id())
        {
            watch.call = None;
            watch.embed.destroy();
            watch.embed_failed = false;
        }
        let Some(room) = room else {
            watch.failed_room = None;
            return;
        };
        match &mut watch.call {
            Some(call) => {
                if call.devices != devices {
                    call.handle.set_participants(devices.clone());
                    call.devices = devices;
                }
                if call.prefs != prefs {
                    call.handle.set_preferences(prefs.clone());
                    call.prefs = prefs;
                }
            }
            None if watch.failed_room.as_ref() != Some(&room) => {
                match core.watch_together(room.clone(), devices.clone(), prefs.clone()) {
                    Ok(handle) => {
                        let changes = handle.changes();
                        let listener = cx.spawn(async move |cx| {
                            while changes.recv().await.is_ok() {
                                cx.update(changed);
                            }
                        });
                        watch.call = Some(Call {
                            account: core.account_id(),
                            room,
                            handle,
                            devices,
                            prefs,
                            opened: None,
                            _listener: listener,
                        });
                    }
                    Err(error) => {
                        tracing::warn!("watch together is not available: {error:#}");
                        watch.failed_room = Some(room);
                    }
                }
            }
            None => {}
        }
    });
}

/// The backend reported a change (or the way to show the page did): opens the page in the
/// browser where that is how it is shown, and redraws.
fn changed(cx: &mut App) {
    let url = cx.update_global::<Watch, _>(|watch, _| {
        let presentation = presentation(embedding_available(), watch.embed_failed);
        let call = watch.call.as_mut()?;
        let snapshot = call.handle.snapshot();
        let visible = snapshot
            .visible()
            .then(|| snapshot.shared.as_ref().map(|s| s.session.clone()))
            .flatten();
        if visible.is_none() {
            // Showing the video again opens the page again.
            call.opened = None;
        }
        let open =
            browser_session_to_open(presentation, visible.as_deref(), call.opened.as_deref())
                .map(str::to_owned)?;
        call.opened = Some(open);
        Some(model::browser_url(call.handle.player_url()))
    });
    if let Some(url) = url {
        cx.open_url(&url);
    }
    cx.refresh_windows();
}

/// What the call has to show, once watching together works in it.
pub(crate) fn snapshot(cx: &App) -> Option<WatchSnapshot> {
    let snapshot = cx.try_global::<Watch>()?.call.as_ref()?.handle.snapshot();
    snapshot.available.then_some(snapshot)
}

/// How the player page is shown in this call.
pub(crate) fn current_presentation(cx: &App) -> Presentation {
    presentation(
        embedding_available(),
        cx.try_global::<Watch>().is_some_and(|w| w.embed_failed),
    )
}

/// Starts the video of a pasted link for everybody in the call.
pub(crate) fn start(input: &str, cx: &App) -> Result<(), &'static str> {
    let call = cx
        .try_global::<Watch>()
        .and_then(|w| w.call.as_ref())
        .ok_or("Watching together is not available right now.")?;
    call.handle.start(input).map(|_| ()).map_err(|_| NOT_A_LINK)
}

fn with_handle(cx: &App, act: impl FnOnce(&WatchTogether)) {
    if let Some(call) = cx.try_global::<Watch>().and_then(|w| w.call.as_ref()) {
        act(&call.handle);
    }
}

/// Hides the video for us only.
pub(crate) fn close_for_me(cx: &App) {
    with_handle(cx, WatchTogether::close_for_me);
}

/// Ends the video for everybody.
pub(crate) fn stop_for_everyone(cx: &App) {
    with_handle(cx, WatchTogether::stop_for_everyone);
}

/// Shows the video we closed again.
pub(crate) fn reopen(cx: &App) {
    with_handle(cx, WatchTogether::reopen);
}

/// The page with the player in the default browser.
pub(crate) fn open_player(cx: &App) {
    if let Some(call) = cx.try_global::<Watch>().and_then(|w| w.call.as_ref()) {
        cx.open_url(&model::browser_url(call.handle.player_url()));
    }
}

/// The video on YouTube itself, in the default browser.
pub(crate) fn open_on_youtube(cx: &App) {
    if let Some(shared) = snapshot(cx).and_then(|s| s.shared) {
        cx.open_url(&watch_url(&shared.video_id));
    }
}

/// Our own volume of the video (never shared). Moving the slider unmutes.
pub(crate) fn set_volume(volume: u8, cx: &mut App) {
    settings::edit(cx, |s| {
        s.watch_together_volume = volume.min(100);
        s.watch_together_muted = false;
    });
}

pub(crate) fn toggle_mute(cx: &mut App) {
    settings::edit(cx, |s| s.watch_together_muted = !s.watch_together_muted);
}

pub(crate) fn set_quality(quality: QualityChoice, cx: &mut App) {
    settings::edit(cx, |s| s.watch_together_quality = quality);
}

/// Called while the player area is painted: puts the webview over it, or takes it off the
/// screen while something covers it (see [`cover`]).
pub(crate) fn place(bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    PLACED.store(true, Ordering::Relaxed);
    let rect = webview_rect(
        bounds.origin.x.into(),
        bounds.origin.y.into(),
        bounds.size.width.into(),
        bounds.size.height.into(),
    );
    let covered = COVERED.load(Ordering::Relaxed);
    let failed = cx.update_global::<Watch, _>(|watch, _| {
        let Some(call) = &watch.call else {
            watch.embed.hide();
            return false;
        };
        let wanted = webview_visible(PlayerShown {
            video_visible: call.handle.snapshot().visible(),
            area_present: rect.is_some(),
            covered,
        });
        match rect.filter(|_| wanted) {
            Some(rect) => {
                let url = call.handle.player_url().to_owned();
                if let Err(error) = watch.embed.show(window, &url, rect) {
                    tracing::warn!("the player webview could not be created: {error}");
                    watch.embed.destroy();
                    watch.embed_failed = true;
                    return true;
                }
            }
            None => watch.embed.hide(),
        }
        false
    });
    if failed {
        // The panel shows the browser card from the next frame on, and the page opens there.
        cx.defer(changed);
    }
}

/// Takes the webview off the screen: the player area is not part of this frame.
pub(crate) fn hide_player(cx: &mut App) {
    if cx.has_global::<Watch>() {
        cx.update_global::<Watch, _>(|watch, _| watch.embed.hide());
    }
}
