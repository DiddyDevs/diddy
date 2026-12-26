//! A plugin's part of the call view (permission `page`): its page and what it describes with
//! `set-call-view`, here as data for `views/call/plugin_panel.rs` to draw. The plugin (the one
//! that ships with Diddy is `diddy-watch-together`) decides everything: it gives the page with
//! `set-page`, talks to it with `page-post`, and what the user presses comes back to it as
//! `ui-action`; the panel's controls change its settings. The rules are in
//! `plugin_page_model`; `diddy_core::plugin_host::page` serves the page.
//!
//! Each enabled page plugin owns its server and webview for the duration of a call.
//! Switching panels hides a webview without interrupting playback. Linux and plugins
//! whose webview fails use separate browser pages instead.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use diddy_core::plugin_host::page::PageDocument;
use diddy_core::plugin_host::{PageReport, PageServer};
use diddy_plugins::call_view::{CallPanel, CallView, UiAction, url_ok};
use diddy_plugins::manager::PluginSetting;
use diddy_plugins::{CallInfo, Permission, PluginEvent, SettingValue};
use gpui::{App, BorrowAppContext as _, Bounds, Global, Pixels, Task, Window};

use crate::plugin_page_model::{
    self as model, Panels, PlayerShown, Presentation, browser_session_to_open, embedding_available,
    navigation_allowed, presentation, toggle_value, webview_rect, webview_visible, with_pending,
};
use crate::state::AppState;
use crate::{plugin_calls, plugins};

#[cfg(any(target_os = "macos", target_os = "windows", target_family = "wasm"))]
#[cfg_attr(target_family = "wasm", path = "page_embed_browser.rs")]
#[cfg_attr(not(target_family = "wasm"), path = "page_embed_wry.rs")]
mod embed;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_family = "wasm")))]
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

struct Server {
    page: PageServer,
    _reports: Task<()>,
}

impl Server {
    fn start(plugin: &str, cx: &mut App) -> Option<Self> {
        let core = AppState::global(cx).read(cx).core().clone();
        let (page, reports) = core
            .plugin_page_server()
            .map_err(|error| {
                tracing::warn!(plugin, "cannot start the plugin page: {error:#}");
            })
            .ok()?;
        let origin = page.origin().to_owned();
        #[cfg(target_family = "wasm")]
        let origin = if plugin == crate::plugins::WATCH_TOGETHER {
            web_sys::window()
                .and_then(|w| w.location().origin().ok())
                .unwrap_or(origin)
        } else {
            origin
        };
        let plugin = plugin.to_owned();
        let listener = cx.spawn(async move |cx| {
            while let Ok(report) = reports.recv().await {
                let report = match report {
                    PageReport::Connected => diddy_plugins::PageReport::Connected(origin.clone()),
                    PageReport::Message(data) => diddy_plugins::PageReport::Message(data),
                };
                let plugin = plugin.clone();
                cx.update(|cx| {
                    plugin_calls::run(cx, move |m| {
                        m.dispatch_to(&plugin, &PluginEvent::Page(report))
                    })
                    .detach();
                });
            }
        });
        Some(Self {
            page,
            _reports: listener,
        })
    }
}

#[derive(Default)]
struct PluginPage {
    server: Option<Server>,
    document: Option<PageDocument>,
    frame_hosts: Vec<String>,
    view: CallView,
    /// Values the call view set that the plugin host has not stored yet.
    pending: Vec<(String, SettingValue)>,
    embed: embed::Embedded,
    embed_failed: bool,
    /// The page key last opened in the browser, independent of tab selection.
    opened: Option<String>,
}

impl PluginPage {
    fn start(&mut self, plugin: &str, cx: &mut App) {
        self.server = Server::start(plugin, cx);
        if let Some(server) = &self.server {
            server.page.set_document(self.document.clone());
            self.open_if_needed(cx);
        }
    }

    fn presentation(&self) -> Presentation {
        presentation(embedding_available(), self.embed_failed)
    }

    fn open_if_needed(&mut self, cx: &App) {
        let shown = self.view.page();
        if shown.is_none() {
            self.opened = None;
        }
        if let Some(server) = &self.server
            && let Some(key) =
                browser_session_to_open(self.presentation(), shown, self.opened.as_deref())
        {
            self.opened = Some(key.to_owned());
            cx.open_url(&model::browser_url(server.page.url()));
        }
    }
}

#[derive(Default)]
struct PluginPages {
    /// Account and room. A change of participants keeps every page alive.
    call: Option<(String, String)>,
    /// Also the stable order of buttons and tabs.
    pages: BTreeMap<String, PluginPage>,
    panels: Panels,
}

impl PluginPages {
    fn reconcile(
        &mut self,
        enabled: BTreeMap<String, Vec<String>>,
        mut start: impl FnMut(&str, &mut PluginPage),
    ) {
        self.pages.retain(|id, page| {
            let keep = enabled.get(id) == Some(&page.frame_hosts);
            if !keep {
                self.panels.update(id, false);
            }
            keep
        });
        for (id, frame_hosts) in enabled {
            self.pages.entry(id.clone()).or_insert_with(|| {
                let mut page = PluginPage {
                    frame_hosts,
                    ..Default::default()
                };
                if self.call.is_some() {
                    start(&id, &mut page);
                }
                page
            });
        }
    }
}

impl Global for PluginPages {}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(PluginPages::default());
    plugins_changed(cx);
}

/// Destroys embedded child webviews when the last GPUI window closes to the
/// tray so WebView2 / WKWebView processes do not stay alive hidden (and do not
/// remain attached to a destroyed parent window on reopen).
pub(crate) fn destroy_embeds(cx: &mut App) {
    if !cx.has_global::<PluginPages>() {
        return;
    }
    cx.update_global::<PluginPages, _>(|state, _| {
        for page in state.pages.values_mut() {
            page.embed.destroy();
        }
    });
}

pub(crate) fn call_changed(call: Option<&CallInfo>, cx: &mut App) {
    let call = call.map(|call| {
        (
            AppState::global(cx).read(cx).core().account_id(),
            call.room_id.clone(),
        )
    });
    cx.update_global::<PluginPages, _>(|state, cx| {
        if state.call == call {
            return;
        }
        // A plugin can supply its document before the call starts.
        if state.call.is_some() {
            state.panels = Panels::default();
            for page in state.pages.values_mut() {
                *page = PluginPage {
                    frame_hosts: std::mem::take(&mut page.frame_hosts),
                    ..Default::default()
                };
            }
        }
        state.call = call;
        if state.call.is_some() {
            for (id, page) in &mut state.pages {
                page.start(id, cx);
            }
        }
        cx.refresh_windows();
    });
}

/// Drop only the departing plugin's server, listener, pending values and webview.
/// A changed frame allowlist also needs a fresh navigation handler and origin.
pub(crate) fn plugins_changed(cx: &mut App) {
    let Some(plugins) = plugins::Plugins::try_global(cx) else {
        return;
    };
    let enabled: BTreeMap<_, _> = plugins
        .read(cx)
        .summaries()
        .iter()
        .filter(|p| p.enabled && p.permissions.contains(&Permission::Page))
        .map(|p| (p.id.clone(), p.frame_hosts.clone()))
        .collect();
    cx.update_global::<PluginPages, _>(|state, cx| {
        state.reconcile(enabled, |id, page| page.start(id, cx));
        cx.refresh_windows();
    });
}

fn page<'a>(plugin: &str, cx: &'a App) -> Option<&'a PluginPage> {
    cx.try_global::<PluginPages>()?.pages.get(plugin)
}

/// The page of the plugin (`set-page`).
pub(crate) fn set_page(plugin: &str, html: String, cx: &mut App) {
    cx.update_global::<PluginPages, _>(|state, _| {
        let Some(page) = state.pages.get_mut(plugin) else {
            return;
        };
        // The fixed player needs an origin for the YouTube IFrame API.
        // Never give the application origin to HTML received from a plugin.
        #[cfg(target_family = "wasm")]
        let html = if plugin == crate::plugins::WATCH_TOGETHER {
            "watch-together".to_owned()
        } else {
            html
        };
        page.document = Some(PageDocument {
            html: html.into(),
            frame_hosts: page.frame_hosts.clone(),
        });
        if let Some(server) = &page.server {
            server.page.set_document(page.document.clone());
        }
    });
}

pub(crate) fn post(plugin: &str, message: String, cx: &mut App) {
    if let Some(server) = page(plugin, cx).and_then(|p| p.server.as_ref()) {
        server.page.post(message);
    }
}

pub(crate) fn set_view(plugin: &str, view: CallView, cx: &mut App) {
    cx.update_global::<PluginPages, _>(|state, cx| {
        let Some(page) = state.pages.get_mut(plugin) else {
            return;
        };
        state.panels.update(plugin, view.panel.is_some());
        page.view = view;
        page.open_if_needed(cx);
        cx.refresh_windows();
    });
}

/// In plugin id order. A server that failed to start is retried next call.
pub(crate) fn views(cx: &App) -> impl Iterator<Item = (&str, &CallView)> {
    cx.try_global::<PluginPages>()
        .filter(|state| state.call.is_some())
        .into_iter()
        .flat_map(|state| &state.pages)
        .map(|(id, page)| (id.as_str(), &page.view))
}

pub(crate) fn front(cx: &App) -> Option<(&str, &CallPanel)> {
    let state = cx.try_global::<PluginPages>()?;
    state.call.as_ref()?;
    let id = state.panels.front()?;
    Some((id, page(id, cx)?.view.panel.as_ref()?))
}

pub(crate) fn select(plugin: &str, cx: &mut App) {
    cx.update_global::<PluginPages, _>(|state, _| state.panels.select(plugin));
    cx.refresh_windows();
}

pub(crate) fn current_presentation(plugin: &str, cx: &App) -> Option<Presentation> {
    let page = page(plugin, cx)?;
    page.server.as_ref().map(|_| page.presentation())
}

/// Tells the plugin the user pressed `id` (with the text of a dialog). Resolves to what to tell
/// the user if the plugin refused.
pub(crate) fn press(
    plugin: String,
    id: String,
    value: Option<String>,
    cx: &mut App,
) -> Task<Result<(), String>> {
    let event = PluginEvent::UiAction(UiAction { id, value });
    let answers = plugin_calls::run(cx, move |manager| manager.dispatch_to(&plugin, &event));
    cx.spawn(async move |_| match answers.await.into_iter().next() {
        Some((_, answer)) => answer,
        None => Err(diddy_i18n::t!("The plugin is not available right now.").into()),
    })
}

/// The plugin's page in the default browser.
pub(crate) fn open_page(plugin: &str, cx: &App) {
    if let Some(server) = page(plugin, cx).and_then(|p| p.server.as_ref()) {
        cx.open_url(&model::browser_url(server.page.url()));
    }
}

/// A link of the plugin's panel, in the default browser (the plugin host let only `https://`
/// addresses through; checked again).
pub(crate) fn open_link(url: &str, cx: &App) {
    if url_ok(url) {
        cx.open_url(url);
    }
}

/// The plugin's name, which says whose dialog or notice this is once there are several.
pub(crate) fn name(plugin: &str, cx: &App) -> String {
    plugins::Plugins::try_global(cx)
        .and_then(|plugins| {
            plugins
                .read(cx)
                .summaries()
                .iter()
                .find(|p| p.id == plugin)
                .map(|p| p.name.clone())
        })
        .unwrap_or_else(|| plugin.to_owned())
}

/// The settings of the plugin whose part the call shows, with what the call view just changed.
pub(crate) fn settings(plugin: &str, cx: &App) -> Vec<PluginSetting> {
    let settings = plugins::Plugins::try_global(cx)
        .and_then(|plugins| {
            plugins
                .read(cx)
                .summaries()
                .iter()
                .find(|p| p.id == plugin)
                .map(|p| p.settings.clone())
        })
        .unwrap_or_default();
    match page(plugin, cx) {
        Some(state) => with_pending(settings, &state.pending),
        None => settings,
    }
}

/// Sets one of the plugin's settings from the call view.
pub(crate) fn set_setting(plugin: &str, key: &str, value: SettingValue, cx: &mut App) {
    let changed = cx.update_global::<PluginPages, _>(|pages, _| {
        let Some(state) = pages.pages.get_mut(plugin) else {
            return false;
        };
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
    let plugin = plugin.to_owned();
    let stored = plugin_calls::set_setting(plugin.clone(), key.to_owned(), value.clone(), cx);
    let key = key.to_owned();
    cx.spawn(async move |cx| {
        stored.await;
        cx.update(|cx| {
            cx.update_global::<PluginPages, _>(|pages, _| {
                let Some(state) = pages.pages.get_mut(&plugin) else {
                    return;
                };
                state.pending.retain(|(k, v)| !(*k == key && *v == value));
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

/// A volume slider moved: the new value, and the mute setting next to it off.
pub(crate) fn set_volume(
    plugin: &str,
    setting: &str,
    mute: Option<&str>,
    value: i64,
    cx: &mut App,
) {
    set_setting(plugin, setting, SettingValue::Number(value), cx);
    if let Some(mute) = mute
        && toggle_value(&settings(plugin, cx), mute) == Some(true)
    {
        set_setting(plugin, mute, SettingValue::Toggle(false), cx);
    }
}

/// Turns a `toggle` setting over.
pub(crate) fn toggle(plugin: &str, setting: &str, cx: &mut App) {
    let on = toggle_value(&settings(plugin, cx), setting).unwrap_or(false);
    set_setting(plugin, setting, SettingValue::Toggle(!on), cx);
}

/// Called while the player area is painted: puts the webview over it, or takes it off the
/// screen while something covers it (see [`cover`]).
pub(crate) fn place(plugin: &str, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    PLACED.store(true, Ordering::Relaxed);
    let rect = webview_rect(
        bounds.origin.x.into(),
        bounds.origin.y.into(),
        bounds.size.width.into(),
        bounds.size.height.into(),
    );
    let covered = COVERED.load(Ordering::Relaxed);
    cx.update_global::<PluginPages, _>(|pages, cx| {
        for (id, page) in &mut pages.pages {
            if id != plugin || pages.panels.front() != Some(plugin) {
                page.embed.hide();
            }
        }
        if pages.panels.front() != Some(plugin) {
            return;
        }
        let Some(state) = pages.pages.get_mut(plugin) else {
            return;
        };
        let Some(server) = &state.server else { return };
        let wanted = webview_visible(PlayerShown {
            video_visible: state.view.page().is_some(),
            area_present: rect.is_some(),
            covered,
        });
        let Some(rect) = rect.filter(|_| wanted) else {
            state.embed.hide();
            return;
        };
        let url = server.page.url();
        let page = url.to_owned();
        let hosts = state.frame_hosts.clone();
        let allowed = move |target: String| navigation_allowed(&target, &page, &hosts);
        if let Err(error) = state.embed.show(window, url, rect, allowed) {
            tracing::warn!(plugin, "cannot show the plugin page's webview: {error}");
            state.embed.destroy();
            state.embed_failed = true;
            let plugin = plugin.to_owned();
            cx.defer(move |cx| {
                cx.update_global::<PluginPages, _>(|pages, cx| {
                    if let Some(page) = pages.pages.get_mut(&plugin) {
                        page.open_if_needed(cx);
                    }
                });
                cx.refresh_windows();
            });
        }
    });
}

/// Takes all webviews off the screen without interrupting their playback.
pub(crate) fn hide_player(cx: &mut App) {
    if cx.has_global::<PluginPages>() {
        cx.update_global::<PluginPages, _>(|state, _| {
            for page in state.pages.values_mut() {
                page.embed.hide();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_and_removing_a_neighbour_preserves_the_other_page() {
        let mut state = PluginPages {
            call: Some(("me".into(), "room".into())),
            ..Default::default()
        };
        let watch = ("watch".to_owned(), vec!["video.example".to_owned()]);
        let games = ("games".to_owned(), Vec::new());
        state.reconcile([watch.clone()].into(), |_, page| {
            page.opened = Some("session".into());
            page.pending
                .push(("volume".into(), SettingValue::Number(12)));
        });
        state.panels.update("watch", true);
        state.reconcile([watch.clone(), games].into(), |id, page| {
            assert_eq!(id, "games");
            assert!(page.opened.is_none() && page.pending.is_empty());
            page.embed_failed = true;
        });
        assert_eq!(
            state.pages.keys().map(String::as_str).collect::<Vec<_>>(),
            ["games", "watch"]
        );
        state.panels.update("games", true);
        state.reconcile([watch].into(), |_, _| panic!("watch restarted"));
        assert_eq!(state.panels.front(), Some("watch"));
        assert_eq!(state.pages.len(), 1);
        let page = &state.pages["watch"];
        assert_eq!(page.opened.as_deref(), Some("session"));
        assert_eq!(page.pending[0].1, SettingValue::Number(12));
        assert_eq!(page.frame_hosts, ["video.example"]);
        assert!(!page.embed_failed);
    }
}
