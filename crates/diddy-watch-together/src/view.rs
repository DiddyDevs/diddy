//! What the call view shows of watch together (the WIT `call-view`), drawn by Diddy as the
//! previous client's `WatchTogether.tsx` drew it: the call bar's button, the link dialog, the
//! panel with the player, its buttons, the volume and quality of this device, the hint line
//! and the toast. And what the user's presses mean (`ui-action`).

use sha2::{Digest, Sha256};

use crate::engine::WatchSnapshot;
use crate::page::watch_url;
use crate::prefs::{AUTO_QUALITY, WatchPrefs};

/// The ids of the plugin's settings the panel's controls are bound to (`plugin.json`).
pub const VOLUME: &str = "volume";
pub const MUTED: &str = "muted";
pub const QUALITY: &str = "quality";

/// The ids of what the user can press.
pub const START: &str = "start";
pub const REOPEN: &str = "reopen";
pub const CLOSE: &str = "close";
pub const STOP: &str = "stop";

const ICON: &str = "play";
const TITLE: &str = "Watch together";

/// The text of the link dialog.
pub const LINK_EXPLANATION: &str = "Paste a YouTube link. Everybody in the call gets the video; play, pause and seeking are shared, volume and quality stay yours.";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CallView {
    pub button: Option<CallButton>,
    pub panel: Option<CallPanel>,
    pub toast: Option<(u64, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallButton {
    pub icon: &'static str,
    pub label: &'static str,
    pub lit: bool,
    pub press: ButtonPress,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ButtonPress {
    Action(&'static str),
    /// The link dialog (its texts are constants).
    LinkDialog,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallPanel {
    pub icon: &'static str,
    pub title: &'static str,
    /// The key of the page: a new one for every video.
    pub page: String,
    /// "Open on YouTube" and the like.
    pub video_url: String,
    pub error: Option<String>,
    /// "now 720p"
    pub now_playing: Option<String>,
    pub hint: String,
}

/// Something the user pressed, as the plugin acts on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Press {
    Start(String),
    Reopen,
    CloseForMe,
    StopForEveryone,
}

/// What `ui-action` with `id` and `value` means; `None` for what the plugin never showed.
pub fn press(id: &str, value: Option<String>) -> Option<Press> {
    Some(match id {
        START => Press::Start(value.unwrap_or_default()),
        REOPEN => Press::Reopen,
        CLOSE => Press::CloseForMe,
        STOP => Press::StopForEveryone,
        _ => return None,
    })
}

/// The call view in a call (`None` outside of one: then there is nothing to show).
pub fn call_view(snapshot: Option<&WatchSnapshot>, prefs: &WatchPrefs) -> CallView {
    let Some(snapshot) = snapshot else {
        return CallView::default();
    };
    let running = snapshot.running();
    let hidden = snapshot.hidden();
    let button = CallButton {
        icon: ICON,
        label: if hidden {
            "Show the video"
        } else if running {
            "Watch another video together"
        } else {
            "Watch together"
        },
        lit: running,
        press: if hidden {
            ButtonPress::Action(REOPEN)
        } else {
            ButtonPress::LinkDialog
        },
    };
    let reported = snapshot.quality.current.as_deref();
    let panel = snapshot
        .shared
        .as_ref()
        .filter(|_| snapshot.visible())
        .map(|shared| CallPanel {
            icon: ICON,
            title: TITLE,
            page: page_key(&shared.session),
            video_url: watch_url(&shared.video_id),
            error: snapshot.error.as_ref().map(|error| error.text.clone()),
            now_playing: now_playing(reported),
            hint: hint_line(prefs.quality.as_deref(), reported, prefs.sponsorblock),
        });
    CallView {
        button: Some(button),
        panel,
        toast: snapshot
            .toast
            .as_ref()
            .map(|toast| (toast.id, toast.text.clone())),
    }
}

/// The page key of a session: short lower-case hex, whatever the session id of another client
/// looks like.
pub fn page_key(session: &str) -> String {
    hex::encode(&Sha256::digest(session.as_bytes())[..8])
}

/// Whether YouTube plays another quality than the chosen one (`None`: Auto, nothing chosen).
pub fn quality_ignored(choice: Option<&str>, reported: Option<&str>) -> bool {
    match (choice.filter(|c| *c != AUTO_QUALITY), reported) {
        (Some(wanted), Some(reported)) => wanted != reported,
        _ => false,
    }
}

/// The line under the player: the volume is only yours, and when YouTube ignored the chosen
/// quality or SponsorBlock is on, why the picture or the video behaves so.
pub fn hint_line(choice: Option<&str>, reported: Option<&str>, sponsorblock: bool) -> String {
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

/// "now 720p", when YouTube reported a quality it plays.
pub fn now_playing(reported: Option<&str>) -> Option<String> {
    let name = reported.filter(|name| *name != "unknown")?;
    let label = quality_label(name).unwrap_or(name);
    Some(format!("now {label}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{PlayerError, QualityReport, WatchToast};
    use crate::protocol::{Playback, SharedWatch};

    fn snapshot(running: bool, closed: bool) -> WatchSnapshot {
        let shared = SharedWatch {
            session: "Ab12".into(),
            video_id: "dQw4w9WgXcQ".into(),
            state: if running {
                Playback::Playing
            } else {
                Playback::Stopped
            },
            position: 0.0,
            rate: 1.0,
            ts: 0,
            seq: 1,
            sender: "@al:x".into(),
        };
        WatchSnapshot {
            closed_session: closed.then(|| shared.session.clone()),
            shared: Some(shared),
            toast: None,
            error: None,
            quality: QualityReport::default(),
        }
    }

    #[test]
    fn outside_a_call_there_is_nothing() {
        assert_eq!(call_view(None, &WatchPrefs::default()), CallView::default());
    }

    #[test]
    fn the_button_says_what_a_press_does() {
        let prefs = WatchPrefs::default();
        let idle = call_view(Some(&snapshot(false, false)), &prefs);
        let button = idle.button.unwrap();
        assert_eq!(button.label, "Watch together");
        assert!(!button.lit);
        assert_eq!(button.press, ButtonPress::LinkDialog);
        assert!(idle.panel.is_none());

        let running = call_view(Some(&snapshot(true, false)), &prefs);
        assert_eq!(
            running.button.as_ref().unwrap().label,
            "Watch another video together"
        );
        assert!(running.button.unwrap().lit);
        let panel = running.panel.unwrap();
        assert_eq!(
            panel.video_url,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        assert_eq!(panel.page, page_key("Ab12"));

        let hidden = call_view(Some(&snapshot(true, true)), &prefs);
        let button = hidden.button.unwrap();
        assert_eq!(button.label, "Show the video");
        assert_eq!(button.press, ButtonPress::Action(REOPEN));
        assert!(hidden.panel.is_none());
    }

    #[test]
    fn the_panel_carries_the_error_quality_and_toast() {
        let mut playing = snapshot(true, false);
        playing.error = Some(PlayerError {
            code: 150,
            text: "The owner does not allow embedding.".into(),
        });
        playing.quality.current = Some("hd720".into());
        playing.toast = Some(WatchToast {
            id: 3,
            text: "Al started a video".into(),
        });
        let prefs = WatchPrefs {
            quality: Some("hd1080".into()),
            sponsorblock: true,
            ..WatchPrefs::default()
        };
        let view = call_view(Some(&playing), &prefs);
        let panel = view.panel.unwrap();
        assert_eq!(
            panel.error.as_deref(),
            Some("The owner does not allow embedding.")
        );
        assert_eq!(panel.now_playing.as_deref(), Some("now 720p"));
        assert!(panel.hint.contains("ignored your choice"));
        assert!(panel.hint.ends_with("SponsorBlock."));
        assert_eq!(view.toast, Some((3, "Al started a video".into())));
    }

    #[test]
    fn page_keys_are_short_lower_case_hex() {
        let key = page_key("Some Session/Id");
        assert_eq!(key.len(), 16);
        assert!(
            key.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(page_key("a"), page_key("b"));
    }

    #[test]
    fn presses_mean_what_the_view_offered() {
        assert_eq!(
            press(START, Some("https://youtu.be/x".into())),
            Some(Press::Start("https://youtu.be/x".into()))
        );
        assert_eq!(press(START, None), Some(Press::Start(String::new())));
        assert_eq!(press(REOPEN, None), Some(Press::Reopen));
        assert_eq!(press(CLOSE, None), Some(Press::CloseForMe));
        assert_eq!(press(STOP, None), Some(Press::StopForEveryone));
        assert_eq!(press("other", None), None);
    }

    #[test]
    fn the_hint_adds_only_what_applies() {
        let base = hint_line(None, None, false);
        assert!(base.starts_with("Volume and quality are yours only."));
        assert!(!base.contains("ignored") && !base.contains("SponsorBlock"));
        // Auto never counts as ignored; neither does a matching or unknown quality.
        assert_eq!(hint_line(None, Some("tiny"), false), base);
        assert_eq!(hint_line(Some(AUTO_QUALITY), Some("tiny"), false), base);
        assert_eq!(hint_line(Some("hd720"), Some("hd720"), false), base);
        assert_eq!(hint_line(Some("hd720"), None, false), base);
        let ignored = hint_line(Some("hd1080"), Some("medium"), false);
        assert!(ignored.starts_with(&base) && ignored.contains("ignored your choice"));
        let both = hint_line(Some("hd1080"), Some("medium"), true);
        assert!(both.ends_with(" Sponsor segments are skipped with SponsorBlock."));
    }

    #[test]
    fn the_reported_quality_reads_as_a_label() {
        assert_eq!(now_playing(Some("hd720")).as_deref(), Some("now 720p"));
        assert_eq!(now_playing(Some("unknown")), None);
        assert_eq!(now_playing(None), None);
        assert_eq!(now_playing(Some("weird")).as_deref(), Some("now weird"));
        assert_eq!(quality_label("nope"), None);
    }
}
