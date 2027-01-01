use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::engine::{Notice, WatchSnapshot};
use crate::page::watch_url;
use crate::plugin::Inputs;
use crate::prefs::{AUTO_QUALITY, WatchPrefs};
use crate::texts::{Texts, texts};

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

/// So much of a name goes into a notice (characters).
const NAME_CHARS: usize = 40;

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
    /// The words of the link dialog.
    pub texts: &'static Texts,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ButtonPress {
    Action(&'static str),
    /// The link dialog (its words are the button's `texts`).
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
    /// The words of the controls and the buttons.
    pub texts: &'static Texts,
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

/// How `user_id` is called in a notice: the name the host knows, else the ID, short and without
/// control characters, which the host refuses.
fn person(names: &BTreeMap<String, String>, user_id: &str) -> String {
    let name = names.get(user_id).map_or(user_id, String::as_str);
    name.chars()
        .filter(|c| !c.is_control())
        .take(NAME_CHARS)
        .collect()
}

fn notice_text(texts: &Texts, names: &BTreeMap<String, String>, notice: &Notice) -> String {
    match notice {
        Notice::Did { user_id, change } => texts.did(&person(names, user_id), *change),
        Notice::Skipped(category) => texts.skipped(*category),
    }
}

/// The call view in a call (`None` outside of one: then there is nothing to show).
pub fn call_view(
    snapshot: Option<&WatchSnapshot>,
    prefs: &WatchPrefs,
    inputs: &Inputs,
) -> CallView {
    let Some(snapshot) = snapshot else {
        return CallView::default();
    };
    let texts = texts(&inputs.language);
    let running = snapshot.running();
    let hidden = snapshot.hidden();
    let button = CallButton {
        icon: ICON,
        label: if hidden {
            texts.show_video
        } else if running {
            texts.watch_another
        } else {
            texts.watch_together
        },
        lit: running,
        press: if hidden {
            ButtonPress::Action(REOPEN)
        } else {
            ButtonPress::LinkDialog
        },
        texts,
    };
    let reported = snapshot.quality.current.as_deref();
    let panel = snapshot
        .shared
        .as_ref()
        .filter(|_| snapshot.visible())
        .map(|shared| CallPanel {
            icon: ICON,
            title: texts.watch_together,
            page: page_key(&shared.session),
            video_url: watch_url(&shared.video_id),
            error: snapshot
                .error
                .as_ref()
                .map(|error| texts.player_error(error.code)),
            now_playing: texts.now_playing(reported),
            hint: hint_line(
                texts,
                prefs.quality.as_deref(),
                reported,
                prefs.sponsorblock,
            ),
            texts,
        });
    CallView {
        button: Some(button),
        panel,
        toast: snapshot
            .toast
            .as_ref()
            .map(|toast| (toast.id, notice_text(texts, &inputs.names, &toast.notice))),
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
pub fn hint_line(
    texts: &Texts,
    choice: Option<&str>,
    reported: Option<&str>,
    sponsorblock: bool,
) -> String {
    let mut hint = String::from(texts.hint);
    if quality_ignored(choice, reported) {
        hint.push_str(texts.hint_ignored_quality);
    }
    if sponsorblock {
        hint.push_str(texts.hint_sponsorblock);
    }
    hint
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Change, PlayerError, QualityReport, WatchToast};
    use crate::protocol::{Playback, SharedWatch};

    fn in_language(language: &str) -> Inputs {
        Inputs {
            language: language.into(),
            names: BTreeMap::from([("@al:x".into(), "Al".into())]),
        }
    }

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
            author: crate::protocol::CallDevice {
                user_id: "@al:x".into(),
                device_id: "A".into(),
            },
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
        assert_eq!(
            call_view(None, &WatchPrefs::default(), &Inputs::default()),
            CallView::default()
        );
    }

    #[test]
    fn the_button_says_what_a_press_does() {
        let prefs = WatchPrefs::default();
        let english = in_language("en");
        let idle = call_view(Some(&snapshot(false, false)), &prefs, &english);
        let button = idle.button.unwrap();
        assert_eq!(button.label, "Watch together");
        assert!(!button.lit);
        assert_eq!(button.press, ButtonPress::LinkDialog);
        assert!(idle.panel.is_none());

        let running = call_view(Some(&snapshot(true, false)), &prefs, &english);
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

        let hidden = call_view(Some(&snapshot(true, true)), &prefs, &english);
        let button = hidden.button.unwrap();
        assert_eq!(button.label, "Show the video");
        assert_eq!(button.press, ButtonPress::Action(REOPEN));
        assert!(hidden.panel.is_none());
    }

    #[test]
    fn the_panel_carries_the_error_quality_and_toast() {
        let mut playing = snapshot(true, false);
        playing.error = Some(PlayerError { code: 150 });
        playing.quality.current = Some("hd720".into());
        playing.toast = Some(WatchToast {
            id: 3,
            notice: Notice::Did {
                user_id: "@al:x".into(),
                change: Change::Started,
            },
        });
        let prefs = WatchPrefs {
            quality: Some("hd1080".into()),
            sponsorblock: true,
            ..WatchPrefs::default()
        };
        let view = call_view(Some(&playing), &prefs, &in_language("en"));
        let panel = view.panel.unwrap();
        assert!(panel.error.unwrap().contains("outside YouTube"));
        assert_eq!(panel.now_playing.as_deref(), Some("now 720p"));
        assert!(panel.hint.contains("ignored your choice"));
        assert!(panel.hint.ends_with("SponsorBlock."));
        assert_eq!(view.toast, Some((3, "Al started a video".into())));

        let german = call_view(Some(&playing), &prefs, &in_language("de-AT"));
        assert_eq!(german.toast, Some((3, "Al hat ein Video gestartet".into())));
        assert_eq!(german.panel.unwrap().title, "Zusammen schauen");
    }

    #[test]
    fn a_name_is_short_and_plain_and_the_id_stands_in_for_none() {
        let names = BTreeMap::from([("@a:x".into(), format!("A\u{7}{}", "l".repeat(50)))]);
        assert_eq!(person(&names, "@a:x"), format!("A{}", "l".repeat(39)));
        assert_eq!(person(&names, "@b:x"), "@b:x");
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
        let english = texts("en");
        let hint =
            |choice, reported, sponsorblock| hint_line(english, choice, reported, sponsorblock);
        let base = hint(None, None, false);
        assert!(base.starts_with("Volume and quality are yours only."));
        assert!(!base.contains("ignored") && !base.contains("SponsorBlock"));
        // Auto never counts as ignored; neither does a matching or unknown quality.
        assert_eq!(hint(None, Some("tiny"), false), base);
        assert_eq!(hint(Some(AUTO_QUALITY), Some("tiny"), false), base);
        assert_eq!(hint(Some("hd720"), Some("hd720"), false), base);
        assert_eq!(hint(Some("hd720"), None, false), base);
        let ignored = hint(Some("hd1080"), Some("medium"), false);
        assert!(ignored.starts_with(&base) && ignored.contains("ignored your choice"));
        let both = hint(Some("hd1080"), Some("medium"), true);
        assert!(both.ends_with(" Sponsor segments are skipped with SponsorBlock."));
    }
}
