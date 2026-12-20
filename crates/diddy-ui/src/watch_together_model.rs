//! The rules of the Watch together UI (#89), apart from GPUI and the webview: what the plugin
//! hears of the call, the choices of the call view (the plugin's settings), which label the call bar's button has, what the link
//! dialog says, the hint under the player, where the player is shown and where exactly.
//!
//! The previous client's `WatchTogether.tsx` is the reference for the wording.

use diddy_core::settings::Settings;
use diddy_core::{CallParticipant, SessionState};
use diddy_plugins::manager::PluginSetting;
use diddy_plugins::{CallDevice, CallInfo, SettingKind, SettingValue, WatchView};

use crate::audio_model::seek_fraction;

/// Where the YouTube page of the backend is shown.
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
    cfg!(any(target_os = "macos", target_os = "windows"))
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

/// The session whose player page has to be opened in the browser now: only in
/// [`Presentation::Browser`], once per visible session (and again after "Show the video").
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
/// to play on its own, so watch together's page asks for a click first.
pub fn browser_url(player_url: &str) -> String {
    format!("{player_url}#browser")
}

/// The video on YouTube itself ("Open on YouTube"), until the plugin names its own links (#757).
/// The plugin host lets only real video ids (URL-safe characters) into the view.
pub fn watch_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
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

/// This device's choices for the video as the call view shows them: the watch together
/// plugin's settings (`plugin.json`), until the plugin describes its controls itself (#757).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchChoices {
    pub volume: u8,
    pub muted: bool,
    /// The `value` of the chosen quality option.
    pub quality: String,
    /// The quality options: value and label.
    pub qualities: Vec<(String, String)>,
    pub sponsorblock: bool,
}

/// The quality option that lets YouTube decide.
pub const AUTO_QUALITY: &str = "auto";

/// Ids of the plugin's settings the call view changes.
pub const VOLUME: &str = "volume";
pub const MUTED: &str = "muted";
pub const QUALITY: &str = "quality";
pub const SPONSORBLOCK: &str = "sponsorblock";

/// The choices from the plugin's settings; what it does not declare keeps a default.
pub fn watch_choices(settings: &[PluginSetting]) -> WatchChoices {
    let mut choices = WatchChoices {
        volume: 80,
        muted: false,
        quality: AUTO_QUALITY.to_owned(),
        qualities: Vec::new(),
        sponsorblock: false,
    };
    for setting in settings {
        match (setting.spec.id.as_str(), &setting.value) {
            (VOLUME, SettingValue::Number(volume)) => {
                choices.volume = u8::try_from((*volume).clamp(0, 100)).unwrap_or(100);
            }
            (MUTED, SettingValue::Toggle(muted)) => choices.muted = *muted,
            (QUALITY, SettingValue::Choice(quality)) => {
                choices.quality = quality.clone();
                if let SettingKind::Choice { options, .. } = &setting.spec.kind {
                    choices.qualities = options
                        .iter()
                        .map(|option| (option.value.clone(), option.label.clone()))
                        .collect();
                }
            }
            (SPONSORBLOCK, SettingValue::Toggle(on)) => choices.sponsorblock = *on,
            _ => {}
        }
    }
    choices
}

impl WatchChoices {
    /// The label of the chosen quality.
    pub fn quality_label(&self) -> &str {
        self.qualities
            .iter()
            .find(|(value, _)| *value == self.quality)
            .map_or(self.quality.as_str(), |(_, label)| label.as_str())
    }
}

/// Watch together's choices from settings files before they were the plugin's settings, as
/// values of its settings (the plugin's manifest checks them).
pub fn legacy_watch_settings(settings: &Settings) -> Vec<(&'static str, SettingValue)> {
    let mut values = Vec::new();
    if let Some(on) = settings.watch_together_sponsorblock {
        values.push((SPONSORBLOCK, SettingValue::Toggle(on)));
    }
    if let Some(volume) = settings.watch_together_volume {
        values.push((VOLUME, SettingValue::Number(volume.clamp(0, 100))));
    }
    if let Some(muted) = settings.watch_together_muted {
        values.push((MUTED, SettingValue::Toggle(muted)));
    }
    if let Some(quality) = &settings.watch_together_quality {
        values.push((QUALITY, SettingValue::Choice(quality.clone())));
    }
    values
}

/// Whether YouTube plays another quality than the chosen one (only worth telling the user when
/// the choice is not Auto).
pub fn quality_ignored(choice: &str, reported: Option<&str>) -> bool {
    choice != AUTO_QUALITY && reported.is_some_and(|reported| reported != choice)
}

/// The label of a quality name YouTube reports.
pub fn quality_label(name: &str) -> Option<&'static str> {
    Some(match name {
        "auto" => "Auto",
        "tiny" => "144p",
        "small" => "240p",
        "medium" => "360p",
        "large" => "480p",
        "hd720" => "720p",
        "hd1080" => "1080p",
        "hd1440" => "1440p",
        "hd2160" => "2160p",
        "highres" => "Highest",
        _ => return None,
    })
}

/// What the button in the call bar looks like and does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchButton {
    pub label: &'static str,
    /// Highlighted: a video is running.
    pub lit: bool,
    /// A click shows the video again instead of asking for a link.
    pub reopens: bool,
}

/// The button of the call bar, or `None` while watching together cannot work (`view` is `None`:
/// no call, or the plugin is switched off).
pub fn button(view: Option<&WatchView>) -> Option<WatchButton> {
    let view = view?;
    let running = view.running();
    let hidden = view.hidden();
    Some(WatchButton {
        label: if hidden {
            "Show the video"
        } else if running {
            "Watch another video together"
        } else {
            "Watch together"
        },
        lit: running,
        reopens: hidden,
    })
}

/// The text of the link dialog.
pub const LINK_EXPLANATION: &str = "Paste a YouTube link. Everybody in the call gets the video; play, pause and seeking are shared, volume and quality stay yours.";

/// "Start for everyone" can be pressed once something was typed.
pub fn can_submit(input: &str) -> bool {
    !input.trim().is_empty()
}

/// The line under the player: the volume is only yours, and when YouTube ignored the chosen
/// quality or SponsorBlock is on, why the picture or the video behaves so.
pub fn hint_line(choice: &str, reported: Option<&str>, sponsorblock: bool) -> String {
    let mut hint = String::from(
        "Volume and quality are yours only. Use headphones: the video plays on your device and speakers would leak into your microphone.",
    );
    if quality_ignored(choice, reported) {
        hint.push_str(
            " YouTube decides the quality itself and ignored your choice; the gear in the player changes it for you only.",
        );
    }
    if sponsorblock {
        hint.push_str(" Sponsor segments are skipped with SponsorBlock.");
    }
    hint
}

/// "now 720p", when YouTube reported a quality it plays.
pub fn now_playing(reported: Option<&str>) -> Option<String> {
    let name = reported.filter(|name| *name != "unknown")?;
    let label = quality_label(name).unwrap_or(name);
    Some(format!("now {label}"))
}

/// The volume (0 to 100) of a click or drag at `x` on a slider that starts at `left` and is
/// `width` wide.
pub fn volume_at(x: f32, left: f32, width: f32) -> u8 {
    (seek_fraction(x, left, width) * 100.).round() as u8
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

/// Whether the webview may go to `url`: the plugin's page itself (below its token), blank frames,
/// and HTTPS addresses of the hosts the manifest names for frames. Everything else is refused,
/// so the page cannot leave for, or send data to, a site the plugin did not name (#760). On
/// macOS this is asked for every frame, on Windows for the page itself.
pub fn navigation_allowed(url: &str, page_url: &str, frame_hosts: &[String]) -> bool {
    if !page_url.is_empty() && url.starts_with(page_url) {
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
    /// The snapshot says a video is on and not closed for you.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_stays_on_its_own_and_the_named_sites() {
        let page = "http://127.0.0.1:4000/abc123/";
        let frames = ["www.youtube-nocookie.com".to_owned()];
        let allowed = |url: &str| navigation_allowed(url, page, &frames);
        assert!(allowed("http://127.0.0.1:4000/abc123/"));
        assert!(allowed("http://127.0.0.1:4000/abc123/#browser"));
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
    fn the_video_links_to_youtube() {
        assert_eq!(
            watch_url("dQw4w9WgXcQ"),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }

    #[test]
    fn the_browser_gets_the_click_gate() {
        assert_eq!(
            browser_url("http://127.0.0.1:4000/abc/"),
            "http://127.0.0.1:4000/abc/#browser"
        );
    }
    use diddy_plugins::WatchVideo;

    fn view(running: bool, closed: bool) -> WatchView {
        WatchView {
            video: running.then(|| WatchVideo {
                session: "abcdefgh".into(),
                video_id: "dQw4w9WgXcQ".into(),
                changed_by: "@a:x".into(),
            }),
            closed,
            ..WatchView::default()
        }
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

    fn setting(spec: serde_json::Value, value: SettingValue) -> PluginSetting {
        PluginSetting {
            spec: serde_json::from_value(spec).unwrap(),
            value,
        }
    }

    #[test]
    fn the_plugins_settings_become_the_choices_of_the_call_view() {
        let settings = [
            setting(
                serde_json::json!({"id":"volume","label":"V","type":"range","min":0,"max":100,"default":80}),
                SettingValue::Number(35),
            ),
            setting(
                serde_json::json!({"id":"muted","label":"M","type":"toggle","default":false}),
                SettingValue::Toggle(true),
            ),
            setting(
                serde_json::json!({"id":"quality","label":"Q","type":"choice","default":"auto",
                    "options":[{"value":"auto","label":"Auto"},{"value":"large","label":"480p"}]}),
                SettingValue::Choice("large".into()),
            ),
            setting(
                serde_json::json!({"id":"sponsorblock","label":"S","type":"toggle","default":false}),
                SettingValue::Toggle(true),
            ),
        ];
        let choices = watch_choices(&settings);
        assert_eq!((choices.volume, choices.muted), (35, true));
        assert_eq!(choices.quality, "large");
        assert_eq!(choices.quality_label(), "480p");
        assert_eq!(choices.qualities.len(), 2);
        assert!(choices.sponsorblock);
        let none = watch_choices(&[]);
        assert_eq!((none.volume, none.quality.as_str()), (80, AUTO_QUALITY));
        assert_eq!(none.quality_label(), AUTO_QUALITY);
    }

    #[test]
    fn old_choices_become_the_plugins_settings() {
        assert!(legacy_watch_settings(&Settings::default()).is_empty());
        let old = Settings {
            watch_together_sponsorblock: Some(true),
            watch_together_volume: Some(400),
            watch_together_muted: Some(false),
            watch_together_quality: Some("hd720".into()),
            ..Settings::default()
        };
        assert_eq!(
            legacy_watch_settings(&old),
            [
                (SPONSORBLOCK, SettingValue::Toggle(true)),
                (VOLUME, SettingValue::Number(100)),
                (MUTED, SettingValue::Toggle(false)),
                (QUALITY, SettingValue::Choice("hd720".into())),
            ]
        );
    }

    #[test]
    fn a_different_quality_is_only_noticed_for_a_chosen_one() {
        assert!(quality_ignored("hd1080", Some("large")));
        assert!(!quality_ignored("hd1080", Some("hd1080")));
        assert!(!quality_ignored(AUTO_QUALITY, Some("large")));
        assert!(!quality_ignored("hd1080", None));
        assert_eq!(quality_label("tiny"), Some("144p"));
        assert_eq!(quality_label("nope"), None);
    }

    #[test]
    fn the_page_is_embedded_only_where_the_platform_has_a_webview() {
        assert_eq!(presentation(true, false), Presentation::Embedded);
        assert_eq!(presentation(false, false), Presentation::Browser);
        // WebView2 missing: the browser takes over.
        assert_eq!(presentation(true, true), Presentation::Browser);
        assert_eq!(presentation(false, true), Presentation::Browser);
        assert_eq!(
            embedding_available(),
            cfg!(any(target_os = "macos", target_os = "windows"))
        );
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
    fn the_button_says_what_a_click_does() {
        let idle = button(Some(&view(false, false))).unwrap();
        assert_eq!(idle.label, "Watch together");
        assert!(!idle.lit && !idle.reopens);

        let running = button(Some(&view(true, false))).unwrap();
        assert_eq!(running.label, "Watch another video together");
        assert!(running.lit && !running.reopens);

        let hidden = button(Some(&view(true, true))).unwrap();
        assert_eq!(hidden.label, "Show the video");
        assert!(hidden.lit && hidden.reopens);
    }

    #[test]
    fn there_is_no_button_while_it_cannot_work() {
        assert_eq!(button(None), None);
    }

    #[test]
    fn the_dialog_can_be_sent_once_something_was_typed() {
        assert!(!can_submit("  "));
        assert!(can_submit("x"));
    }

    #[test]
    fn the_hint_adds_only_what_applies() {
        let base = hint_line(AUTO_QUALITY, None, false);
        assert!(base.starts_with("Volume and quality are yours only."));
        assert!(!base.contains("ignored"));
        assert!(!base.contains("SponsorBlock"));

        // Auto never counts as ignored; neither does a matching or unknown quality.
        assert_eq!(hint_line(AUTO_QUALITY, Some("tiny"), false), base);
        assert_eq!(hint_line("hd720", Some("hd720"), false), base);
        assert_eq!(hint_line("hd720", None, false), base);

        let ignored = hint_line("hd1080", Some("medium"), false);
        assert!(ignored.starts_with(&base));
        assert!(ignored.contains("ignored your choice"));

        let both = hint_line("hd1080", Some("medium"), true);
        assert!(both.ends_with(" Sponsor segments are skipped with SponsorBlock."));
        assert!(both.contains("ignored your choice"));
        assert!(hint_line(AUTO_QUALITY, None, true).contains("SponsorBlock"));
    }

    #[test]
    fn the_reported_quality_reads_as_a_label() {
        assert_eq!(now_playing(Some("hd720")).as_deref(), Some("now 720p"));
        assert_eq!(now_playing(Some("unknown")), None);
        assert_eq!(now_playing(None), None);
        assert_eq!(now_playing(Some("weird")).as_deref(), Some("now weird"));
    }

    #[test]
    fn the_slider_gives_a_whole_volume_within_range() {
        assert_eq!(volume_at(150., 100., 200.), 25);
        assert_eq!(volume_at(0., 100., 200.), 0);
        assert_eq!(volume_at(900., 100., 200.), 100);
        assert_eq!(volume_at(f32::NAN, 100., 200.), 0);
        assert_eq!(volume_at(101., 100., 300.), 0);
        assert_eq!(volume_at(103., 100., 300.), 1);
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
