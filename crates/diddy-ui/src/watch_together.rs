//! A plugin's page in the call (permission `page`) and, until plugins describe their own part
//! of the call view (#757), watch together's controls around it. The plugin (the one that ships
//! with Diddy is `diddy-watch-together`) decides everything: it gives the page with `set-page`,
//! talks to it with `page-post` and says what the call view shows through `set-watch-view`; the
//! buttons here are watch actions for it (see `plugin_calls`). The rules of the UI are in
//! `watch_together_model`; `diddy_core::plugin_host::page` serves the page.
//!
//! There is one page server per call, started with the call and dropped when the call ends or
//! the account or room changes; it serves the page of [`PluginManager::page_plugin`]. Where the page is shown depends on the platform: in a child
//! webview of the call view on macOS and Windows, in the browser on Linux (and anywhere the
//! webview cannot be created).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use diddy_core::plugin_host::page::PageDocument;
use diddy_core::plugin_host::{PageReport, PageServer};
#[cfg(doc)]
use diddy_plugins::manager::PluginManager;
use diddy_plugins::manager::PluginSetting;
use diddy_plugins::{CallInfo, PluginEvent, SettingValue, WatchAction, WatchView};
use gpui::{App, BorrowAppContext as _, Bounds, Global, Pixels, Task, Window};

use crate::state::AppState;
use crate::watch_together_model::{
    self as model, MUTED, PlayerShown, Presentation, QUALITY, VOLUME, WatchChoices,
    browser_session_to_open, embedding_available, navigation_allowed, presentation, watch_choices,
    watch_url, webview_rect, webview_visible,
};
use crate::{plugin_calls, plugins};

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
    server: PageServer,
    player_url: String,
    /// The session whose page was opened in the browser.
    opened: Option<String>,
    _reports: Task<()>,
}

#[derive(Default)]
struct Watch {
    call: Option<Call>,
    /// Starting the page failed for this room; do not retry on every change of the state.
    failed_room: Option<String>,
    /// What the plugin last said the call view shows, and which plugin that is.
    view: Option<(String, WatchView)>,
    /// The page the plugin gave (it gives it once a call starts), and which plugin that is.
    page: Option<(String, PageDocument)>,
    /// The page's `frame-hosts`, which the webview's navigation check reads (#760).
    frame_hosts: Arc<Mutex<Vec<String>>>,
    /// Values the call view set that the plugin host has not stored yet, shown meanwhile.
    pending: Vec<(String, SettingValue)>,
    embed: embed::Embedded,
    /// The webview could not be created: the browser takes over for this call.
    embed_failed: bool,
}

impl Global for Watch {}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(Watch::default());
}

/// The call changed (see `plugin_calls`): the page server lives as long as the call.
pub(crate) fn call_changed(call: Option<&CallInfo>, cx: &mut App) {
    let core = AppState::global(cx).read(cx).core().clone();
    let account = core.account_id();
    let room = call.map(|call| call.room_id.clone());
    cx.update_global::<Watch, _>(|watch, cx| {
        if watch
            .call
            .as_ref()
            .is_some_and(|c| Some(&c.room) != room.as_ref() || c.account != account)
        {
            watch.call = None;
            watch.view = None;
            watch.page = None;
            watch
                .frame_hosts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            watch.embed.destroy();
            watch.embed_failed = false;
        }
        let Some(room) = room else {
            watch.failed_room = None;
            return;
        };
        if watch.call.is_some() || watch.failed_room.as_ref() == Some(&room) {
            return;
        }
        match core.plugin_page_server() {
            Ok((server, reports)) => {
                let origin = server.origin().to_owned();
                server.set_document(watch.page.as_ref().map(|(_, page)| page.clone()));
                let listener = cx.spawn(async move |cx| {
                    while let Ok(report) = reports.recv().await {
                        let report = match report {
                            PageReport::Connected => {
                                diddy_plugins::PageReport::Connected(origin.clone())
                            }
                            PageReport::Message(data) => diddy_plugins::PageReport::Message(data),
                        };
                        let event = PluginEvent::Page(report);
                        cx.update(|cx| {
                            plugin_calls::run(cx, move |m| m.dispatch_event(&event)).detach();
                        });
                    }
                });
                watch.call = Some(Call {
                    account: account.clone(),
                    room,
                    player_url: server.url().to_owned(),
                    server,
                    opened: None,
                    _reports: listener,
                });
            }
            Err(error) => {
                tracing::warn!("plugin pages are not available: {error:#}");
                watch.failed_room = Some(room);
            }
        }
    });
    cx.refresh_windows();
}

/// The page of the plugin (`set-page`).
pub(crate) fn set_page(plugin_id: &str, html: String, cx: &mut App) {
    if !is_page_plugin(plugin_id, cx) {
        return;
    }
    let frame_hosts = plugins::Plugins::try_global(cx)
        .and_then(|plugins| {
            plugins
                .read(cx)
                .summaries()
                .iter()
                .find(|p| p.id == plugin_id)
                .map(|p| p.frame_hosts.clone())
        })
        .unwrap_or_default();
    let document = PageDocument {
        html: html.into(),
        frame_hosts,
    };
    cx.update_global::<Watch, _>(|watch, _| {
        if let Some(call) = &watch.call {
            call.server.set_document(Some(document.clone()));
        }
        *watch
            .frame_hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = document.frame_hosts.clone();
        watch.page = Some((plugin_id.to_owned(), document));
    });
}

/// A text of the plugin for its page (`page-post`).
pub(crate) fn post(plugin_id: &str, message: String, cx: &mut App) {
    if !is_page_plugin(plugin_id, cx) {
        return;
    }
    if let Some(call) = cx.try_global::<Watch>().and_then(|w| w.call.as_ref()) {
        call.server.post(message);
    }
}

/// The plugin whose page the call shows (the host routes the page to one plugin only).
fn is_page_plugin(plugin_id: &str, cx: &App) -> bool {
    page_plugin(cx).is_some_and(|id| id == plugin_id)
}

fn page_plugin(cx: &App) -> Option<String> {
    plugins::Plugins::try_global(cx)
        .and_then(|plugins| plugins.read(cx).manager().and_then(|m| m.page_plugin()))
}

/// The plugins changed: when the one whose page the call shows is gone (switched off,
/// removed), the page goes dark, also in the browser, and the call view forgets its video.
pub(crate) fn plugins_changed(cx: &mut App) {
    let driver = page_plugin(cx);
    let gone = cx.update_global::<Watch, _>(|watch, _| {
        let gone_by = |shown_by: &String| Some(shown_by) != driver.as_ref();
        if watch.page.as_ref().is_some_and(|(by, _)| gone_by(by)) {
            watch.page = None;
            watch
                .frame_hosts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            if let Some(call) = &watch.call {
                call.server.set_document(None);
            }
        }
        let gone = watch.view.as_ref().is_some_and(|(by, _)| gone_by(by));
        if gone {
            watch.view = None;
        }
        gone
    });
    if gone {
        changed(cx);
    }
}

/// What the plugin says the call view shows.
pub(crate) fn set_view(plugin_id: &str, view: WatchView, cx: &mut App) {
    if !is_page_plugin(plugin_id, cx) {
        return;
    }
    cx.update_global::<Watch, _>(|watch, _| {
        watch.view = Some((plugin_id.to_owned(), view));
    });
    changed(cx);
}

/// The view changed (or the way to show the page did): opens the page in the browser where
/// that is how it is shown, and redraws.
fn changed(cx: &mut App) {
    let url = cx.update_global::<Watch, _>(|watch, _| {
        let presentation = presentation(embedding_available(), watch.embed_failed);
        let visible = watch
            .view
            .as_ref()
            .filter(|(_, view)| view.visible())
            .and_then(|(_, view)| view.video.as_ref())
            .map(|video| video.session.clone());
        let call = watch.call.as_mut()?;
        if visible.is_none() {
            // Showing the video again opens the page again.
            call.opened = None;
        }
        let open =
            browser_session_to_open(presentation, visible.as_deref(), call.opened.as_deref())
                .map(str::to_owned)?;
        call.opened = Some(open);
        Some(model::browser_url(&call.player_url))
    });
    if let Some(url) = url {
        cx.open_url(&url);
    }
    cx.refresh_windows();
}

/// What the call has to show, while watching together works in it: a call with a page server
/// and an enabled plugin with a page.
pub(crate) fn view(cx: &App) -> Option<WatchView> {
    let watch = cx.try_global::<Watch>()?;
    watch.call.as_ref()?;
    let plugin = page_plugin(cx)?;
    match &watch.view {
        Some((shown_by, view)) if *shown_by == plugin => Some(view.clone()),
        // The plugin has not said anything yet: nothing runs.
        _ => Some(WatchView::default()),
    }
}

/// How the player page is shown in this call.
pub(crate) fn current_presentation(cx: &App) -> Presentation {
    presentation(
        embedding_available(),
        cx.try_global::<Watch>().is_some_and(|w| w.embed_failed),
    )
}

/// Starts the video of a pasted link for everybody in the call. Resolves to what to tell the
/// user if that did not work.
pub(crate) fn start(input: &str, cx: &mut App) -> Task<Result<(), String>> {
    let answers = action(WatchAction::Start(input.trim().to_owned()), cx);
    cx.spawn(async move |_| {
        let answers = answers.await;
        match answers.into_iter().next() {
            Some((_, answer)) => answer,
            None => Err("Watching together is not available right now.".into()),
        }
    })
}

fn action(action: WatchAction, cx: &mut App) -> Task<Vec<(String, Result<(), String>)>> {
    let event = PluginEvent::WatchAction(action);
    plugin_calls::run(cx, move |manager| manager.dispatch_event(&event))
}

/// Hides the video for us only.
pub(crate) fn close_for_me(cx: &mut App) {
    action(WatchAction::CloseForMe, cx).detach();
}

/// Ends the video for everybody.
pub(crate) fn stop_for_everyone(cx: &mut App) {
    action(WatchAction::StopForEveryone, cx).detach();
}

/// Shows the video we closed again.
pub(crate) fn reopen(cx: &mut App) {
    action(WatchAction::Reopen, cx).detach();
}

/// The page with the player in the default browser.
pub(crate) fn open_player(cx: &App) {
    if let Some(call) = cx.try_global::<Watch>().and_then(|w| w.call.as_ref()) {
        cx.open_url(&model::browser_url(&call.player_url));
    }
}

/// The video on YouTube itself, in the default browser.
pub(crate) fn open_on_youtube(cx: &App) {
    if let Some(video) = view(cx).and_then(|view| view.video) {
        cx.open_url(&watch_url(&video.video_id));
    }
}

/// This device's choices for the video: the settings of the plugin whose page the call shows,
/// with what the call view just changed.
pub(crate) fn choices(cx: &App) -> WatchChoices {
    let mut settings: Vec<PluginSetting> = page_plugin(cx)
        .and_then(|id| {
            plugins::Plugins::try_global(cx)?
                .read(cx)
                .summaries()
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.settings.clone())
        })
        .unwrap_or_default();
    if let Some(watch) = cx.try_global::<Watch>() {
        for (key, value) in &watch.pending {
            if let Some(setting) = settings.iter_mut().find(|s| s.spec.id == *key) {
                setting.value = value.clone();
            }
        }
    }
    watch_choices(&settings)
}

/// Sets one of the plugin's settings from the call view.
fn set(key: &str, value: SettingValue, cx: &mut App) {
    let Some(plugin) = page_plugin(cx) else {
        return;
    };
    let changed = cx.update_global::<Watch, _>(|watch, _| {
        if watch.pending.iter().any(|(k, v)| k == key && *v == value) {
            return false;
        }
        watch.pending.retain(|(k, _)| k != key);
        watch.pending.push((key.to_owned(), value.clone()));
        true
    });
    if !changed {
        return;
    }
    cx.refresh_windows();
    let stored = plugin_calls::set_setting(plugin, key.to_owned(), value.clone(), cx);
    let key = key.to_owned();
    cx.spawn(async move |cx| {
        stored.await;
        cx.update(|cx| {
            cx.update_global::<Watch, _>(|watch, _| {
                watch.pending.retain(|(k, v)| !(*k == key && *v == value));
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Our own volume of the video (never shared). Moving the slider unmutes.
pub(crate) fn set_volume(volume: u8, cx: &mut App) {
    set(VOLUME, SettingValue::Number(i64::from(volume.min(100))), cx);
    if choices(cx).muted {
        set(MUTED, SettingValue::Toggle(false), cx);
    }
}

pub(crate) fn toggle_mute(cx: &mut App) {
    let muted = choices(cx).muted;
    set(MUTED, SettingValue::Toggle(!muted), cx);
}

/// One of the quality options' values.
pub(crate) fn set_quality(quality: String, cx: &mut App) {
    set(QUALITY, SettingValue::Choice(quality), cx);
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
        let video_visible = watch.view.as_ref().is_some_and(|(_, view)| view.visible());
        let wanted = webview_visible(PlayerShown {
            video_visible,
            area_present: rect.is_some(),
            covered,
        });
        match rect.filter(|_| wanted) {
            Some(rect) => {
                let url = call.player_url.clone();
                let page = url.clone();
                let frame_hosts = Arc::clone(&watch.frame_hosts);
                let allowed = move |target: String| {
                    let hosts = frame_hosts.lock().unwrap_or_else(PoisonError::into_inner);
                    navigation_allowed(&target, &page, &hosts)
                };
                if let Err(error) = watch.embed.show(window, &url, rect, allowed) {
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
