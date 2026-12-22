//! A plugin's part of the call view (permission `page`): its page and what it describes with
//! `set-call-view`, here as data for `views/call/plugin_panel.rs` to draw. The plugin (the one
//! that ships with Diddy is `diddy-watch-together`) decides everything: it gives the page with
//! `set-page`, talks to it with `page-post`, and what the user presses comes back to it as
//! `ui-action`; the panel's controls change its settings. The rules are in
//! `plugin_page_model`; `diddy_core::plugin_host::page` serves the page.
//!
//! There is one page server per call, started with the call and dropped when the call ends or
//! the account or room changes; it serves the page of [`PluginManager::page_plugin`]. Where the
//! page is shown depends on the platform: in a child webview of the call view on macOS and
//! Windows, in the browser on Linux (and anywhere the webview cannot be created).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use diddy_core::plugin_host::page::PageDocument;
use diddy_core::plugin_host::{PageReport, PageServer};
use diddy_plugins::call_view::{CallView, UiAction, url_ok};
#[cfg(doc)]
use diddy_plugins::manager::PluginManager;
use diddy_plugins::manager::PluginSetting;
use diddy_plugins::{CallInfo, PluginEvent, SettingValue};
use gpui::{App, BorrowAppContext as _, Bounds, Global, Pixels, Task, Window};

use crate::plugin_page_model::{
    self as model, PlayerShown, Presentation, browser_session_to_open, embedding_available,
    navigation_allowed, presentation, toggle_value, webview_rect, webview_visible, with_pending,
};
use crate::state::AppState;
use crate::{plugin_calls, plugins};

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[path = "page_embed_wry.rs"]
mod embed;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[path = "page_embed_none.rs"]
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
    page_url: String,
    /// The page key whose page was opened in the browser.
    opened: Option<String>,
    _reports: Task<()>,
}

#[derive(Default)]
struct PluginPage {
    call: Option<Call>,
    /// Starting the page failed for this room; do not retry on every change of the state.
    failed_room: Option<String>,
    /// What the plugin last said the call view shows, and which plugin that is.
    view: Option<(String, CallView)>,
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

impl Global for PluginPage {}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(PluginPage::default());
}

/// The call changed (see `plugin_calls`): the page server lives as long as the call.
pub(crate) fn call_changed(call: Option<&CallInfo>, cx: &mut App) {
    let core = AppState::global(cx).read(cx).core().clone();
    let account = core.account_id();
    let room = call.map(|call| call.room_id.clone());
    cx.update_global::<PluginPage, _>(|state, cx| {
        if state
            .call
            .as_ref()
            .is_some_and(|c| Some(&c.room) != room.as_ref() || c.account != account)
        {
            state.call = None;
            state.view = None;
            state.page = None;
            state
                .frame_hosts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            state.embed.destroy();
            state.embed_failed = false;
        }
        let Some(room) = room else {
            state.failed_room = None;
            return;
        };
        if state.call.is_some() || state.failed_room.as_ref() == Some(&room) {
            return;
        }
        match core.plugin_page_server() {
            Ok((server, reports)) => {
                let origin = server.origin().to_owned();
                server.set_document(state.page.as_ref().map(|(_, page)| page.clone()));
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
                state.call = Some(Call {
                    account: account.clone(),
                    room,
                    page_url: server.url().to_owned(),
                    server,
                    opened: None,
                    _reports: listener,
                });
            }
            Err(error) => {
                tracing::warn!("plugin pages are not available: {error:#}");
                state.failed_room = Some(room);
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
    cx.update_global::<PluginPage, _>(|state, _| {
        if let Some(call) = &state.call {
            call.server.set_document(Some(document.clone()));
        }
        *state
            .frame_hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = document.frame_hosts.clone();
        state.page = Some((plugin_id.to_owned(), document));
    });
}

/// A text of the plugin for its page (`page-post`).
pub(crate) fn post(plugin_id: &str, message: String, cx: &mut App) {
    if !is_page_plugin(plugin_id, cx) {
        return;
    }
    if let Some(call) = cx.try_global::<PluginPage>().and_then(|w| w.call.as_ref()) {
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
/// removed), the page goes dark, also in the browser, and its part of the call view goes.
pub(crate) fn plugins_changed(cx: &mut App) {
    let driver = page_plugin(cx);
    let gone = cx.update_global::<PluginPage, _>(|state, _| {
        let gone_by = |shown_by: &String| Some(shown_by) != driver.as_ref();
        if state.page.as_ref().is_some_and(|(by, _)| gone_by(by)) {
            state.page = None;
            state
                .frame_hosts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            if let Some(call) = &state.call {
                call.server.set_document(None);
            }
        }
        let gone = state.view.as_ref().is_some_and(|(by, _)| gone_by(by));
        if gone {
            state.view = None;
        }
        gone
    });
    if gone {
        changed(cx);
    }
}

/// What the plugin says the call view shows (`set-call-view`).
pub(crate) fn set_view(plugin_id: &str, view: CallView, cx: &mut App) {
    if !is_page_plugin(plugin_id, cx) {
        return;
    }
    cx.update_global::<PluginPage, _>(|state, _| {
        state.view = Some((plugin_id.to_owned(), view));
    });
    changed(cx);
}

/// The view changed (or the way to show the page did): opens the page in the browser where
/// that is how it is shown, and redraws.
fn changed(cx: &mut App) {
    let url = cx.update_global::<PluginPage, _>(|state, _| {
        let presentation = presentation(embedding_available(), state.embed_failed);
        let shown = state
            .view
            .as_ref()
            .and_then(|(_, view)| view.page())
            .map(str::to_owned);
        let call = state.call.as_mut()?;
        if shown.is_none() {
            // Showing the page again opens it again.
            call.opened = None;
        }
        let open = browser_session_to_open(presentation, shown.as_deref(), call.opened.as_deref())
            .map(str::to_owned)?;
        call.opened = Some(open);
        Some(model::browser_url(&call.page_url))
    });
    if let Some(url) = url {
        cx.open_url(&url);
    }
    cx.refresh_windows();
}

/// The plugin's part of the call view, while there is one: a call with a page server and an
/// enabled plugin with `page`. Empty until the plugin said what it shows.
pub(crate) fn view(cx: &App) -> Option<CallView> {
    let state = cx.try_global::<PluginPage>()?;
    state.call.as_ref()?;
    let plugin = page_plugin(cx)?;
    match &state.view {
        Some((shown_by, view)) if *shown_by == plugin => Some(view.clone()),
        _ => Some(CallView::default()),
    }
}

/// How the page is shown in this call.
pub(crate) fn current_presentation(cx: &App) -> Presentation {
    presentation(
        embedding_available(),
        cx.try_global::<PluginPage>()
            .is_some_and(|w| w.embed_failed),
    )
}

/// Tells the plugin the user pressed `id` (with the text of a dialog). Resolves to what to tell
/// the user if the plugin refused.
pub(crate) fn press(id: String, value: Option<String>, cx: &mut App) -> Task<Result<(), String>> {
    let event = PluginEvent::UiAction(UiAction { id, value });
    let answers = plugin_calls::run(cx, move |manager| manager.dispatch_event(&event));
    cx.spawn(async move |_| match answers.await.into_iter().next() {
        Some((_, answer)) => answer,
        None => Err(diddy_i18n::t!("The plugin is not available right now.").into()),
    })
}

/// The plugin's page in the default browser.
pub(crate) fn open_page(cx: &App) {
    if let Some(call) = cx.try_global::<PluginPage>().and_then(|w| w.call.as_ref()) {
        cx.open_url(&model::browser_url(&call.page_url));
    }
}

/// A link of the plugin's panel, in the default browser (the plugin host let only `https://`
/// addresses through; checked again).
pub(crate) fn open_link(url: &str, cx: &App) {
    if url_ok(url) {
        cx.open_url(url);
    }
}

/// The settings of the plugin whose part the call shows, with what the call view just changed.
pub(crate) fn settings(cx: &App) -> Vec<PluginSetting> {
    let settings = page_plugin(cx)
        .and_then(|id| {
            plugins::Plugins::try_global(cx)?
                .read(cx)
                .summaries()
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.settings.clone())
        })
        .unwrap_or_default();
    match cx.try_global::<PluginPage>() {
        Some(state) => with_pending(settings, &state.pending),
        None => settings,
    }
}

/// Sets one of the plugin's settings from the call view.
pub(crate) fn set_setting(key: &str, value: SettingValue, cx: &mut App) {
    let Some(plugin) = page_plugin(cx) else {
        return;
    };
    let changed = cx.update_global::<PluginPage, _>(|state, _| {
        if state.pending.iter().any(|(k, v)| k == key && *v == value) {
            return false;
        }
        state.pending.retain(|(k, _)| k != key);
        state.pending.push((key.to_owned(), value.clone()));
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
            cx.update_global::<PluginPage, _>(|state, _| {
                state.pending.retain(|(k, v)| !(*k == key && *v == value));
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

/// A volume slider moved: the new value, and the mute setting next to it off.
pub(crate) fn set_volume(setting: &str, mute: Option<&str>, value: i64, cx: &mut App) {
    set_setting(setting, SettingValue::Number(value), cx);
    if let Some(mute) = mute
        && toggle_value(&settings(cx), mute) == Some(true)
    {
        set_setting(mute, SettingValue::Toggle(false), cx);
    }
}

/// Turns a `toggle` setting over.
pub(crate) fn toggle(setting: &str, cx: &mut App) {
    let on = toggle_value(&settings(cx), setting).unwrap_or(false);
    set_setting(setting, SettingValue::Toggle(!on), cx);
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
    let failed = cx.update_global::<PluginPage, _>(|state, _| {
        let Some(call) = &state.call else {
            state.embed.hide();
            return false;
        };
        let video_visible = state
            .view
            .as_ref()
            .is_some_and(|(_, view)| view.page().is_some());
        let wanted = webview_visible(PlayerShown {
            video_visible,
            area_present: rect.is_some(),
            covered,
        });
        match rect.filter(|_| wanted) {
            Some(rect) => {
                let url = call.page_url.clone();
                let page = url.clone();
                let frame_hosts = Arc::clone(&state.frame_hosts);
                let allowed = move |target: String| {
                    let hosts = frame_hosts.lock().unwrap_or_else(PoisonError::into_inner);
                    navigation_allowed(&target, &page, &hosts)
                };
                if let Err(error) = state.embed.show(window, &url, rect, allowed) {
                    tracing::warn!("the plugin page's webview could not be created: {error}");
                    state.embed.destroy();
                    state.embed_failed = true;
                    return true;
                }
            }
            None => state.embed.hide(),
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
    if cx.has_global::<PluginPage>() {
        cx.update_global::<PluginPage, _>(|state, _| state.embed.hide());
    }
}
