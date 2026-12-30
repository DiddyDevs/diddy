//! The rules of a plugin's part of the call view (permission `page`), apart from GPUI and the
//! webview: what the plugin hears of the call, where its page is shown and where exactly, which
//! pages it may go to, and how the panel's controls read and change the plugin's settings.

use diddy_core::{CallParticipant, SessionState};
use diddy_plugins::manager::PluginSetting;
use diddy_plugins::{CallDevice, CallInfo, SettingKind, SettingValue};

use crate::audio_model::seek_fraction;
use crate::icons::Icon;

/// Where the plugin's page is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    /// In a child webview in the panel above the stage.
    Embedded,
    /// In the default browser; the panel only has a card with a button.
    Browser,
}

/// Whether this platform can show the page inside the window: WebView2 on Windows and WKWebView
/// on macOS come with the system. On Linux it would be WebKitGTK, a heavy dependency that GPUI
/// windows (Wayland and X11) cannot host as a child anyway, so Linux uses the browser.
pub const fn embedding_available() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_family = "wasm"
    ))
}

/// The one decision "webview or browser": the webview where the platform has one, unless
/// creating it failed (no WebView2 runtime, ...), then the browser.
pub fn presentation(embedding_available: bool, embedding_failed: bool) -> Presentation {
    if embedding_available && !embedding_failed {
        Presentation::Embedded
    } else {
        Presentation::Browser
    }
}

/// The page key (see `call-panel`) whose page has to be opened in the browser now: only in
/// [`Presentation::Browser`], once per key the panel shows (and again after it was hidden).
pub fn browser_session_to_open<'a>(
    presentation: Presentation,
    visible_session: Option<&'a str>,
    opened: Option<&str>,
) -> Option<&'a str> {
    visible_session
        .filter(|session| presentation == Presentation::Browser && opened != Some(*session))
}

/// The plugin's page as the browser opens it. The marker tells the page that it runs in a tab:
/// browsers block sound from a tab nobody has clicked in, while the embedded webview is allowed
/// to play on its own, so a page that plays sound may ask for a click first.
pub fn browser_url(player_url: &str) -> String {
    format!("{player_url}#browser")
}

/// The devices in the call, `(user id, device id)`, own device included (the backend wants it),
/// in a fixed order so that an unchanged call compares equal. People whose device is not known
/// (yet) cannot get messages and are left out.
pub fn call_devices(participants: &[CallParticipant]) -> Vec<CallDevice> {
    let mut devices: Vec<_> = participants
        .iter()
        .filter_map(|p| {
            Some(CallDevice {
                user_id: p.user_id.clone(),
                device_id: p.device_id.clone()?,
            })
        })
        .collect();
    devices.sort();
    devices.dedup();
    devices
}

/// The call as plugins see it: its room, who we are and every device in it. `None` without a
/// signed-in session (no own device to send from).
pub fn call_info(
    room_id: &str,
    session: &SessionState,
    participants: &[CallParticipant],
) -> Option<CallInfo> {
    let SessionState::LoggedIn { user_id, device_id } = session else {
        return None;
    };
    Some(CallInfo {
        room_id: room_id.to_owned(),
        own_user_id: user_id.clone(),
        own_device_id: device_id.clone(),
        devices: call_devices(participants),
    })
}

/// The icon of a name the plugin used (one of `diddy_plugins::call_view::ICONS`, which the
/// plugin host checked; anything else is a play icon).
pub fn plugin_icon(name: &str) -> Icon {
    match name {
        "star" => Icon::Star,
        "heart" => Icon::Heart,
        "globe" => Icon::Globe,
        "ball" => Icon::Ball,
        "cup" => Icon::Cup,
        "bulb" => Icon::Bulb,
        "monitor" => Icon::Monitor,
        "photo" => Icon::Photo,
        "info" => Icon::Info,
        "flag" => Icon::Flag,
        "clock" => Icon::Clock,
        "code" => Icon::Code,
        "explore" => Icon::Explore,
        "headphone" => Icon::Headphone,
        "leaf" => Icon::Leaf,
        "smile" => Icon::Smile,
        "sun" => Icon::Sun,
        "bell" => Icon::Bell,
        "video-camera" => Icon::VideoCamera,
        "dice" => Icon::Dice,
        _ => Icon::Play,
    }
}

/// A dialog can be submitted once something was typed.
pub fn can_submit(input: &str) -> bool {
    !input.trim().is_empty()
}

/// The value of a click or drag at `x` on a slider that starts at `left`, is `width` wide and
/// covers `min..=max`, on a step of `step` from `min`.
pub fn slider_value(x: f32, left: f32, width: f32, min: i64, max: i64, step: i64) -> i64 {
    let fraction = f64::from(seek_fraction(x, left, width));
    let span = (max - min).max(0) as f64;
    let raw = min + (fraction * span).round() as i64;
    let step = step.max(1);
    let snapped = min + ((raw - min + step / 2) / step) * step;
    snapped.clamp(min, max.max(min))
}

/// How far along `min..=max` the slider's `value` is, 0 to 1.
pub fn slider_fraction(value: i64, min: i64, max: i64) -> f32 {
    if max <= min {
        return 0.;
    }
    ((value.clamp(min, max) - min) as f64 / (max - min) as f64) as f32
}

/// The setting `id` of the plugin's settings.
pub fn setting<'a>(settings: &'a [PluginSetting], id: &str) -> Option<&'a PluginSetting> {
    settings.iter().find(|setting| setting.spec.id == id)
}

/// A `toggle` setting's value.
pub fn toggle_value(settings: &[PluginSetting], id: &str) -> Option<bool> {
    match setting(settings, id)?.value {
        SettingValue::Toggle(on) => Some(on),
        _ => None,
    }
}

/// A `range` setting: its value, `min`, `max` and `step`.
pub fn range_value(settings: &[PluginSetting], id: &str) -> Option<(i64, i64, i64, i64)> {
    let setting = setting(settings, id)?;
    match (&setting.spec.kind, &setting.value) {
        (SettingKind::Range { min, max, step, .. }, SettingValue::Number(value)) => {
            Some((*value, *min, *max, *step))
        }
        _ => None,
    }
}

/// A `choice` setting: the chosen value and every option as value and label.
pub fn choice_value(
    settings: &[PluginSetting],
    id: &str,
) -> Option<(String, Vec<(String, String)>)> {
    let setting = setting(settings, id)?;
    match (&setting.spec.kind, &setting.value) {
        (SettingKind::Choice { options, .. }, SettingValue::Choice(value)) => Some((
            value.clone(),
            options
                .iter()
                .map(|option| (option.value.clone(), option.label.clone()))
                .collect(),
        )),
        _ => None,
    }
}

/// The label of the chosen option (the value itself if no option has it).
pub fn chosen_label(value: &str, options: &[(String, String)]) -> String {
    options
        .iter()
        .find(|(option, _)| option == value)
        .map_or_else(|| value.to_owned(), |(_, label)| label.clone())
}

/// `settings` with the values the call view set and the plugin host has not stored yet.
pub fn with_pending(
    mut settings: Vec<PluginSetting>,
    pending: &[(String, SettingValue)],
) -> Vec<PluginSetting> {
    for (id, value) in pending {
        if let Some(setting) = settings.iter_mut().find(|s| s.spec.id == *id) {
            setting.value = value.clone();
        }
    }
    settings
}

/// How tall the player is in a window of this height (logical pixels): a good part of the stage
/// without squeezing the tiles and the bar out of small windows.
pub fn player_height(window_height: f32) -> f32 {
    if !window_height.is_finite() {
        return MIN_PLAYER_HEIGHT;
    }
    (window_height * 0.42).clamp(MIN_PLAYER_HEIGHT, MAX_PLAYER_HEIGHT)
}

const MIN_PLAYER_HEIGHT: f32 = 180.;
const MAX_PLAYER_HEIGHT: f32 = 440.;

/// The rectangle of the webview in logical pixels from the top left of the window's content,
/// which is what wry takes for a child webview on Windows (client area) and macOS (content
/// view; wry flips it itself).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The webview rectangle for the player area at `(x, y)` with `(width, height)`, all in GPUI's
/// logical pixels (which already are points on macOS and DPI-scaled units on Windows). Whole
/// pixels, so the native view does not blur or flicker by sub-pixel moves; `None` while there
/// is no area worth a webview (not laid out yet, collapsed or not a number).
pub fn webview_rect(x: f32, y: f32, width: f32, height: f32) -> Option<LogicalRect> {
    if ![x, y, width, height].iter().all(|v| v.is_finite()) {
        return None;
    }
    let (left, top) = (x.round(), y.round());
    let (right, bottom) = ((x + width).round(), (y + height).round());
    let (width, height) = (right - left, bottom - top);
    (width >= 2. && height >= 2.).then(|| LogicalRect {
        x: f64::from(left),
        y: f64::from(top),
        width: f64::from(width),
        height: f64::from(height),
    })
}

fn page_path(rest: &str) -> &str {
    rest.split(['?', '#']).next().unwrap_or_default()
}

/// Whether a path segment would resolve above the page or leave it through an
/// encoded separator. Dot segments are recognised by browsers, also encoded.
fn page_path_leaves(path: &str) -> bool {
    path.contains('\\')
        || path.split('/').any(|segment| {
            let lower = segment.to_ascii_lowercase();
            let dots = lower.replace("%2e", ".");
            dots == "." || dots == ".." || lower.contains("%2f") || lower.contains("%5c")
        })
}

fn stays_on_page(url: &str, page_url: &str) -> bool {
    if page_url.is_empty() {
        return false;
    }
    let Some(rest) = url.strip_prefix(page_url) else {
        return false;
    };
    // A page without its trailing slash must still end at its own path.
    if !page_url.ends_with('/') && !rest.is_empty() && !rest.starts_with(['/', '?', '#']) {
        return false;
    }
    !page_path_leaves(page_path(rest))
}

/// Whether the webview may go to `url`: the plugin's page itself (below its token), blank frames,
/// and HTTPS addresses of the hosts the manifest names for frames. Everything else is refused,
/// so the page cannot leave for, or send data to, a site the plugin did not name (#760). On
/// macOS this is asked for every frame, on Windows for the page itself.
///
/// Navigation within the page is allowed only when every path segment stays below the
/// plugin's page; a segment that climbs out with `..`, an encoded form, or a backslash
/// could reach another route on the same origin.
pub fn navigation_allowed(url: &str, page_url: &str, frame_hosts: &[String]) -> bool {
    if stays_on_page(url, page_url) {
        return true;
    }
    if url == "about:blank" || url == "about:srcdoc" {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    // `user@host` and `host:port` are not what the manifest names.
    !authority.contains(['@', ':', '\\'])
        && frame_hosts
            .iter()
            .any(|host| authority.eq_ignore_ascii_case(host))
}

/// What decides whether the native webview is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerShown {
    /// The plugin's panel shows its page.
    pub video_visible: bool,
    /// The player area is laid out in this frame (the call view is the screen, the panel is
    /// part of it).
    pub area_present: bool,
    /// Something drawn by GPUI is over the stage (a menu, a dialog, the settings): a native
    /// view would draw above it.
    pub covered: bool,
}

/// Whether the webview is shown: only while the area is on screen and nothing is over it.
pub fn webview_visible(shown: PlayerShown) -> bool {
    shown.video_visible && shown.area_present && !shown.covered
}

/// Open panels, least recently shown first. Updating an existing panel (e.g.
/// every tick of a player) must never take the user away from another one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Panels(Vec<String>);

impl Panels {
    pub fn front(&self) -> Option<&str> {
        self.0.last().map(String::as_str)
    }

    /// A new view, or the loss of a plugin (equivalent to no panel).
    pub fn update(&mut self, plugin: &str, open: bool) {
        if !open {
            self.0.retain(|id| id != plugin);
        } else if !self.0.iter().any(|id| id == plugin) {
            self.0.push(plugin.to_owned());
        }
    }

    /// Ignore a click on a tab whose plugin has since closed its panel.
    pub fn select(&mut self, plugin: &str) {
        if let Some(index) = self.0.iter().position(|id| id == plugin) {
            self.0[index..].rotate_left(1);
        }
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_and_stale_clicks_do_not_steal_the_front_panel() {
        let mut panels = Panels::default();
        panels.update("watch", true);
        panels.update("games", true);
        panels.update("watch", true);
        assert_eq!(panels.front(), Some("games"));
        panels.select("watch");
        panels.update("games", false);
        panels.select("games");
        assert_eq!(panels.front(), Some("watch"));
        panels.update("watch", false);
        assert_eq!(panels.front(), None);
    }

    #[test]
    fn closing_restores_the_most_recent_tab_including_manual_switches() {
        let mut panels = Panels::default();
        for plugin in ["c", "a", "b"] {
            panels.update(plugin, true);
            assert_eq!(panels.front(), Some(plugin));
        }
        panels.select("c");
        panels.select("a");
        panels.update("a", false);
        assert_eq!(panels.front(), Some("c"));
        panels.update("c", false);
        assert_eq!(panels.front(), Some("b"));
        panels.update("a", true);
        assert_eq!(panels.front(), Some("a"));
    }

    #[test]
    fn the_page_stays_on_its_own_and_the_named_sites() {
        let page = "http://127.0.0.1:4000/abc123/";
        let frames = ["www.youtube-nocookie.com".to_owned()];
        let allowed = |url: &str| navigation_allowed(url, page, &frames);
        assert!(allowed("http://127.0.0.1:4000/abc123/"));
        assert!(allowed("http://127.0.0.1:4000/abc123/?view=1"));
        assert!(allowed("http://127.0.0.1:4000/abc123/#browser"));
        assert!(allowed("http://127.0.0.1:4000/abc123/?view=1#browser"));
        assert!(allowed("http://127.0.0.1:4000/abc123/sub/page"));
        assert!(allowed("http://127.0.0.1:4000/abc123/sub/page?view=1#clip"));
        let host = "https://player.example/app";
        assert!(navigation_allowed(
            "https://player.example/app",
            host,
            &frames
        ));
        assert!(navigation_allowed(
            "https://player.example/app?view=1#clip",
            host,
            &frames
        ));
        assert!(navigation_allowed(
            "https://player.example/app/next",
            host,
            &frames
        ));
        assert!(navigation_allowed(
            "https://player.example/app/next/?view=1#clip",
            host,
            &frames
        ));
        assert!(!navigation_allowed(
            "https://player.example/app.evil",
            host,
            &frames
        ));
        assert!(allowed("about:blank"));
        assert!(allowed(
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?enablejsapi=1"
        ));
        assert!(allowed("https://WWW.youtube-nocookie.com/embed/x"));
        for refused in [
            "https://example.org/?data=secret",
            "http://www.youtube-nocookie.com/embed/x",
            "https://www.youtube-nocookie.com.evil.org/",
            "https://www.youtube-nocookie.com@evil.org/",
            "https://www.youtube-nocookie.com:8443/",
            "http://127.0.0.1:4000/other/",
            "http://127.0.0.1:4001/abc123/",
            "http://127.0.0.1:4000/abc123/../other/",
            "http://127.0.0.1:4000/abc123/%2e%2e/other/",
            "http://127.0.0.1:4000/abc123/%2e%2e%2fother/",
            "http://127.0.0.1:4000/abc123\\..\\other/",
            "javascript:alert(1)",
            "data:text/html,hi",
            "file:///etc/passwd",
            "about:config",
            "",
        ] {
            assert!(!allowed(refused), "{refused}");
        }
        // Without a page (not started) only blank frames and the named sites.
        assert!(!navigation_allowed(
            "http://127.0.0.1:4000/abc123/",
            "",
            &frames
        ));
    }

    #[test]
    fn the_browser_gets_the_click_gate() {
        assert_eq!(
            browser_url("http://127.0.0.1:4000/abc/"),
            "http://127.0.0.1:4000/abc/#browser"
        );
    }

    fn member(user: &str, device: Option<&str>, local: bool) -> CallParticipant {
        CallParticipant {
            member_id: format!("{user}:{device:?}"),
            user_id: user.into(),
            device_id: device.map(str::to_owned),
            is_local: local,
            connected: true,
            speaking: false,
            mic_muted: false,
            camera_on: false,
            screen_sharing: false,
            hand_raised: false,
            reaction: None,
            key_problem: None,
        }
    }

    #[test]
    fn the_call_devices_include_our_own_and_skip_unknown_ones() {
        let devices = call_devices(&[
            member("@b:x", Some("B1"), false),
            member("@a:x", Some("A1"), true),
            member("@c:x", None, false),
            member("@b:x", Some("B1"), false),
            member("@b:x", Some("B2"), false),
        ]);
        let device = |user: &str, device: &str| CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        };
        assert_eq!(
            devices,
            vec![
                device("@a:x", "A1"),
                device("@b:x", "B1"),
                device("@b:x", "B2"),
            ]
        );
        assert!(call_devices(&[]).is_empty());
    }

    #[test]
    fn plugins_see_the_call_only_when_signed_in() {
        let members = [member("@a:x", Some("A1"), true)];
        let session = SessionState::LoggedIn {
            user_id: "@a:x".into(),
            device_id: "A1".into(),
        };
        let call = call_info("!r:x", &session, &members).unwrap();
        assert_eq!(call.room_id, "!r:x");
        assert_eq!(
            (call.own_user_id.as_str(), call.own_device_id.as_str()),
            ("@a:x", "A1")
        );
        assert_eq!(call.devices.len(), 1);
        assert!(call_info("!r:x", &SessionState::Restoring, &members).is_none());
    }

    fn plugin_setting(spec: serde_json::Value, value: SettingValue) -> PluginSetting {
        PluginSetting {
            spec: serde_json::from_value(spec).unwrap(),
            value,
        }
    }

    fn settings() -> Vec<PluginSetting> {
        vec![
            plugin_setting(
                serde_json::json!({"id":"volume","label":"V","type":"range","min":0,"max":100,"default":80}),
                SettingValue::Number(35),
            ),
            plugin_setting(
                serde_json::json!({"id":"muted","label":"M","type":"toggle","default":false}),
                SettingValue::Toggle(true),
            ),
            plugin_setting(
                serde_json::json!({"id":"quality","label":"Q","type":"choice","default":"auto",
                    "options":[{"value":"auto","label":"Auto"},{"value":"large","label":"480p"}]}),
                SettingValue::Choice("large".into()),
            ),
        ]
    }

    #[test]
    fn controls_read_the_settings_they_are_bound_to() {
        let settings = settings();
        assert_eq!(range_value(&settings, "volume"), Some((35, 0, 100, 1)));
        assert_eq!(toggle_value(&settings, "muted"), Some(true));
        let (chosen, options) = choice_value(&settings, "quality").unwrap();
        assert_eq!(chosen, "large");
        assert_eq!(chosen_label(&chosen, &options), "480p");
        assert_eq!(chosen_label("gone", &options), "gone");
        // Of another kind, or missing: nothing.
        assert_eq!(range_value(&settings, "muted"), None);
        assert_eq!(toggle_value(&settings, "nope"), None);
        assert!(choice_value(&settings, "volume").is_none());
    }

    #[test]
    fn pending_values_are_shown_until_stored() {
        let shown = with_pending(
            settings(),
            &[
                ("volume".into(), SettingValue::Number(50)),
                ("nope".into(), SettingValue::Number(1)),
            ],
        );
        assert_eq!(range_value(&shown, "volume"), Some((50, 0, 100, 1)));
        assert_eq!(shown.len(), 3);
    }

    #[test]
    fn the_page_is_embedded_only_where_the_platform_has_a_webview() {
        assert_eq!(presentation(true, false), Presentation::Embedded);
        assert_eq!(presentation(false, false), Presentation::Browser);
        // WebView2 missing: the browser takes over.
        assert_eq!(presentation(true, true), Presentation::Browser);
        assert_eq!(presentation(false, true), Presentation::Browser);
    }

    #[test]
    fn the_browser_opens_once_per_visible_session() {
        let browser = Presentation::Browser;
        assert_eq!(browser_session_to_open(browser, Some("a"), None), Some("a"));
        assert_eq!(browser_session_to_open(browser, Some("a"), Some("a")), None);
        assert_eq!(
            browser_session_to_open(browser, Some("b"), Some("a")),
            Some("b")
        );
        assert_eq!(browser_session_to_open(browser, None, Some("a")), None);
        assert_eq!(
            browser_session_to_open(Presentation::Embedded, Some("a"), None),
            None
        );
    }

    #[test]
    fn every_icon_a_plugin_may_name_has_its_own() {
        let icons: Vec<Icon> = diddy_plugins::call_view::ICONS
            .iter()
            .map(|name| plugin_icon(name))
            .collect();
        for (index, icon) in icons.iter().enumerate() {
            assert!(!icons[..index].contains(icon), "{index}");
        }
        assert_eq!(plugin_icon("play"), Icon::Play);
        assert_eq!(plugin_icon("unknown"), Icon::Play);
    }

    #[test]
    fn the_dialog_can_be_sent_once_something_was_typed() {
        assert!(!can_submit("  "));
        assert!(can_submit("x"));
    }

    #[test]
    fn the_slider_gives_a_whole_value_within_range() {
        assert_eq!(slider_value(150., 100., 200., 0, 100, 1), 25);
        assert_eq!(slider_value(0., 100., 200., 0, 100, 1), 0);
        assert_eq!(slider_value(900., 100., 200., 0, 100, 1), 100);
        assert_eq!(slider_value(f32::NAN, 100., 200., 0, 100, 1), 0);
        assert_eq!(slider_value(103., 100., 300., 0, 100, 1), 1);
        assert_eq!(slider_value(150., 100., 200., -10, 10, 5), -5);
        assert_eq!(slider_value(199., 100., 200., 0, 100, 25), 50);
        assert_eq!(slider_fraction(25, 0, 100), 0.25);
        assert_eq!(slider_fraction(500, 0, 100), 1.);
        assert_eq!(slider_fraction(5, 5, 5), 0.);
    }

    #[test]
    fn the_player_height_follows_the_window_within_limits() {
        assert_eq!(player_height(100.), 180.);
        assert_eq!(player_height(800.), 336.);
        assert_eq!(player_height(4000.), 440.);
        assert_eq!(player_height(f32::NAN), 180.);
    }

    #[test]
    fn the_webview_follows_the_area_in_whole_pixels() {
        assert_eq!(
            webview_rect(10.4, 20.5, 300.2, 200.0),
            Some(LogicalRect {
                x: 10.,
                y: 21.,
                width: 301.,
                height: 200.
            })
        );
        // Moving by a fraction does not change a thing.
        assert_eq!(
            webview_rect(10.0, 20.0, 300.0, 200.0),
            webview_rect(10.1, 20.1, 300.0, 200.0)
        );
        // Negative positions (scrolled out) are kept; the native view clips itself.
        assert_eq!(webview_rect(-5., 0., 100., 100.).map(|r| r.x), Some(-5.));
    }

    #[test]
    fn there_is_no_webview_for_an_area_that_is_not_there() {
        assert_eq!(webview_rect(0., 0., 0., 100.), None);
        assert_eq!(webview_rect(0., 0., 100., 1.), None);
        assert_eq!(webview_rect(f32::NAN, 0., 100., 100.), None);
        assert_eq!(webview_rect(0., 0., f32::INFINITY, 100.), None);
    }

    #[test]
    fn the_webview_is_shown_only_when_it_is_visible_and_uncovered() {
        let all = PlayerShown {
            video_visible: true,
            area_present: true,
            covered: false,
        };
        assert!(webview_visible(all));
        assert!(!webview_visible(PlayerShown {
            covered: true,
            ..all
        }));
        assert!(!webview_visible(PlayerShown {
            area_present: false,
            ..all
        }));
        assert!(!webview_visible(PlayerShown {
            video_visible: false,
            ..all
        }));
    }
}
