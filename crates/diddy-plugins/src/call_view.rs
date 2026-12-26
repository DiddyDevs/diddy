//! The plugin's part of the call view (`set-call-view`, permission `page`) as plain data, and
//! what makes one acceptable: Diddy draws whatever passes, so every text is bounded and plain,
//! every id short ASCII, every icon one of a fixed list, every link HTTPS and every control
//! bound to a setting of the right kind.

use crate::settings::SettingValue;

/// The icons a plugin may name, by the name it uses.
pub const ICONS: [&str; 21] = [
    "play",
    "star",
    "heart",
    "globe",
    "ball",
    "cup",
    "bulb",
    "monitor",
    "photo",
    "info",
    "flag",
    "clock",
    "code",
    "explore",
    "headphone",
    "leaf",
    "smile",
    "sun",
    "bell",
    "video-camera",
    "dice",
];

const MAX_ID_LEN: usize = 32;
const MAX_LABEL_BYTES: usize = 64;
const MAX_TEXT_BYTES: usize = 512;
const MAX_URL_BYTES: usize = 2048;
const MAX_ACTIONS: usize = 4;
const MAX_CONTROLS: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallView {
    pub button: Option<CallButton>,
    pub panel: Option<CallPanel>,
    pub toast: Option<CallToast>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallButton {
    pub icon: String,
    pub label: String,
    pub lit: bool,
    pub press: ButtonPress,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "tag", content = "val", rename_all = "kebab-case")
)]
pub enum ButtonPress {
    Action(String),
    Dialog(CallDialog),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallDialog {
    pub id: String,
    pub title: String,
    pub description: String,
    pub placeholder: String,
    pub submit: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallPanel {
    pub icon: String,
    pub title: String,
    /// Shows the plugin's page; a new key opens the browser again where it is shown there.
    pub page: Option<String>,
    pub browser_text: String,
    pub browser_button: String,
    pub actions: Vec<PanelAction>,
    pub error: Option<PanelError>,
    pub controls: Vec<PanelControl>,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "tag", content = "val", rename_all = "kebab-case")
)]
pub enum PanelAction {
    Button {
        id: String,
        label: String,
        danger: bool,
    },
    Link(PanelLink),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct PanelLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct PanelError {
    pub text: String,
    pub link: Option<PanelLink>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "tag", content = "val", rename_all = "kebab-case")
)]
pub enum PanelControl {
    Volume(VolumeControl),
    Choice(ChoiceControl),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct VolumeControl {
    pub setting: String,
    pub mute_setting: Option<String>,
    pub tooltip: String,
    pub mute_tooltip: String,
    pub unmute_tooltip: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ChoiceControl {
    pub setting: String,
    pub caption: String,
    pub tooltip: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct CallToast {
    pub id: u64,
    pub text: String,
}

/// What the user pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_family = "wasm",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct UiAction {
    pub id: String,
    pub value: Option<String>,
}

impl CallView {
    /// The key of the page the panel shows, if it shows one.
    pub fn page(&self) -> Option<&str> {
        self.panel.as_ref()?.page.as_deref()
    }
}

fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A line: no control characters at all.
fn line_ok(text: &str, max: usize) -> bool {
    text.len() <= max && !text.chars().any(char::is_control)
}

/// A few sentences: line breaks allowed, other control characters not.
fn text_ok(text: &str, max: usize) -> bool {
    text.len() <= max && !text.chars().any(|c| c.is_control() && c != '\n')
}

fn icon_ok(icon: &str) -> bool {
    ICONS.contains(&icon)
}

/// An `https://` address with a host and nothing that could fool the reader.
pub fn url_ok(url: &str) -> bool {
    url.len() <= MAX_URL_BYTES
        && url.strip_prefix("https://").is_some_and(|rest| {
            let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            let host = &rest[..host_end];
            !host.is_empty()
                && !host.contains('@')
                && !url.chars().any(|c| c.is_control() || c.is_whitespace())
        })
}

fn link_ok(link: &PanelLink) -> bool {
    line_ok(&link.label, MAX_LABEL_BYTES) && !link.label.trim().is_empty() && url_ok(&link.url)
}

/// Whether the setting `id` exists and has a value of the kind `kind` picks.
fn setting_is(
    settings: &[(String, SettingValue)],
    id: &str,
    kind: fn(&SettingValue) -> bool,
) -> bool {
    settings
        .iter()
        .any(|(setting, value)| setting == id && kind(value))
}

/// Whether Diddy can draw `view` for a plugin with `settings`.
pub fn check_call_view(view: &CallView, settings: &[(String, SettingValue)]) -> Result<(), String> {
    let fail = |what: &str| Err(format!("the call view has an invalid {what}"));
    if let Some(button) = &view.button {
        let press_ok = match &button.press {
            ButtonPress::Action(id) => id_ok(id),
            ButtonPress::Dialog(dialog) => {
                id_ok(&dialog.id)
                    && line_ok(&dialog.title, MAX_LABEL_BYTES)
                    && text_ok(&dialog.description, MAX_TEXT_BYTES)
                    && line_ok(&dialog.placeholder, MAX_LABEL_BYTES)
                    && line_ok(&dialog.submit, MAX_LABEL_BYTES)
                    && !dialog.submit.trim().is_empty()
            }
        };
        if !(icon_ok(&button.icon) && line_ok(&button.label, MAX_LABEL_BYTES) && press_ok) {
            return fail("button");
        }
    }
    if let Some(panel) = &view.panel {
        let head_ok = icon_ok(&panel.icon)
            && line_ok(&panel.title, MAX_LABEL_BYTES)
            && panel.page.as_deref().is_none_or(id_ok)
            && line_ok(&panel.browser_text, MAX_LABEL_BYTES)
            && line_ok(&panel.browser_button, MAX_LABEL_BYTES)
            && text_ok(&panel.hint, MAX_TEXT_BYTES);
        if !head_ok {
            return fail("panel");
        }
        let actions_ok = panel.actions.len() <= MAX_ACTIONS
            && panel.actions.iter().all(|action| match action {
                PanelAction::Button { id, label, .. } => {
                    id_ok(id) && line_ok(label, MAX_LABEL_BYTES) && !label.trim().is_empty()
                }
                PanelAction::Link(link) => link_ok(link),
            });
        if !actions_ok {
            return fail("panel action");
        }
        let error_ok = panel.error.as_ref().is_none_or(|error| {
            text_ok(&error.text, MAX_TEXT_BYTES) && error.link.as_ref().is_none_or(link_ok)
        });
        if !error_ok {
            return fail("panel error");
        }
        let controls_ok = panel.controls.len() <= MAX_CONTROLS
            && panel.controls.iter().all(|control| match control {
                PanelControl::Volume(volume) => {
                    setting_is(settings, &volume.setting, |v| {
                        matches!(v, SettingValue::Number(_))
                    }) && volume.mute_setting.as_deref().is_none_or(|mute| {
                        setting_is(settings, mute, |v| matches!(v, SettingValue::Toggle(_)))
                    }) && line_ok(&volume.tooltip, MAX_LABEL_BYTES)
                        && line_ok(&volume.mute_tooltip, MAX_LABEL_BYTES)
                        && line_ok(&volume.unmute_tooltip, MAX_LABEL_BYTES)
                }
                PanelControl::Choice(choice) => {
                    setting_is(settings, &choice.setting, |v| {
                        matches!(v, SettingValue::Choice(_))
                    }) && line_ok(&choice.caption, MAX_LABEL_BYTES)
                        && line_ok(&choice.tooltip, MAX_LABEL_BYTES)
                }
                PanelControl::Text(text) => line_ok(text, MAX_LABEL_BYTES),
            });
        if !controls_ok {
            return fail("panel control");
        }
    }
    if view
        .toast
        .as_ref()
        .is_some_and(|toast| !line_ok(&toast.text, MAX_TEXT_BYTES))
    {
        return fail("toast");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Vec<(String, SettingValue)> {
        vec![
            ("volume".into(), SettingValue::Number(80)),
            ("muted".into(), SettingValue::Toggle(false)),
            ("quality".into(), SettingValue::Choice("auto".into())),
        ]
    }

    fn view() -> CallView {
        CallView {
            button: Some(CallButton {
                icon: "play".into(),
                label: "Watch together".into(),
                lit: false,
                press: ButtonPress::Dialog(CallDialog {
                    id: "start".into(),
                    title: "Watch together".into(),
                    description: "Paste a link.\nEverybody gets it.".into(),
                    placeholder: "https://youtu.be/…".into(),
                    submit: "Start for everyone".into(),
                }),
            }),
            panel: Some(CallPanel {
                icon: "play".into(),
                title: "Watch together".into(),
                page: Some("s1".into()),
                browser_text: "The video plays in your browser".into(),
                browser_button: "Open player".into(),
                actions: vec![
                    PanelAction::Link(PanelLink {
                        label: "YouTube".into(),
                        url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                    }),
                    PanelAction::Button {
                        id: "stop".into(),
                        label: "Stop for everyone".into(),
                        danger: true,
                    },
                ],
                error: None,
                controls: vec![
                    PanelControl::Volume(VolumeControl {
                        setting: "volume".into(),
                        mute_setting: Some("muted".into()),
                        tooltip: "Your video volume".into(),
                        mute_tooltip: "Mute video".into(),
                        unmute_tooltip: "Unmute video".into(),
                    }),
                    PanelControl::Choice(ChoiceControl {
                        setting: "quality".into(),
                        caption: "Quality".into(),
                        tooltip: "Your video quality".into(),
                    }),
                    PanelControl::Text("now 720p".into()),
                ],
                hint: "Volume and quality are yours only.".into(),
            }),
            toast: Some(CallToast {
                id: 1,
                text: "Al started a video".into(),
            }),
        }
    }

    #[test]
    fn a_full_view_passes_and_an_empty_one_too() {
        assert!(check_call_view(&view(), &settings()).is_ok());
        assert!(check_call_view(&CallView::default(), &[]).is_ok());
        assert_eq!(view().page(), Some("s1"));
        assert_eq!(CallView::default().page(), None);
    }

    #[test]
    fn controls_must_be_bound_to_settings_of_their_kind() {
        let mut bad = view();
        let panel = bad.panel.as_mut().unwrap();
        panel.controls[0] = PanelControl::Volume(VolumeControl {
            setting: "quality".into(),
            mute_setting: None,
            tooltip: String::new(),
            mute_tooltip: String::new(),
            unmute_tooltip: String::new(),
        });
        assert!(check_call_view(&bad, &settings()).is_err());
        assert!(check_call_view(&view(), &[]).is_err(), "no such settings");
        let mut mute = view();
        if let PanelControl::Volume(volume) = &mut mute.panel.as_mut().unwrap().controls[0] {
            volume.mute_setting = Some("volume".into());
        }
        assert!(check_call_view(&mute, &settings()).is_err());
    }

    #[test]
    fn texts_ids_icons_and_links_are_checked() {
        let breaks = |change: fn(&mut CallView)| {
            let mut view = view();
            change(&mut view);
            check_call_view(&view, &settings()).is_err()
        };
        assert!(breaks(|v| v.button.as_mut().unwrap().icon = "skull".into()));
        assert!(breaks(|v| v.button.as_mut().unwrap().label = "a\nb".into()));
        assert!(breaks(
            |v| v.button.as_mut().unwrap().press = ButtonPress::Action("Go".into())
        ));
        assert!(breaks(
            |v| v.panel.as_mut().unwrap().page = Some("a b".into())
        ));
        assert!(breaks(|v| v.panel.as_mut().unwrap().hint = "x".repeat(600)));
        assert!(breaks(
            |v| v.panel.as_mut().unwrap().hint = "a\u{1b}[31m".into()
        ));
        assert!(breaks(|v| {
            v.panel.as_mut().unwrap().actions[0] = PanelAction::Link(PanelLink {
                label: "Go".into(),
                url: "javascript:alert(1)".into(),
            });
        }));
        assert!(breaks(|v| {
            v.panel.as_mut().unwrap().error = Some(PanelError {
                text: "x".into(),
                link: Some(PanelLink {
                    label: "Go".into(),
                    url: "http://example.org".into(),
                }),
            });
        }));
        assert!(breaks(|v| {
            let actions = &mut v.panel.as_mut().unwrap().actions;
            actions.extend(actions.clone());
            actions.push(actions[0].clone());
        }));
        assert!(breaks(|v| v.toast.as_mut().unwrap().text = "a\nb".into()));
        // The hint and the dialog's description may have line breaks.
        assert!(!breaks(|v| v.panel.as_mut().unwrap().hint = "a\nb".into()));
    }

    #[test]
    fn links_are_plain_https_addresses() {
        assert!(url_ok("https://www.youtube.com/watch?v=x"));
        assert!(url_ok("https://example.org"));
        for bad in [
            "http://example.org",
            "https://",
            "https:///path",
            "https://user@evil.org",
            "https://exa mple.org",
            "file:///etc/passwd",
        ] {
            assert!(!url_ok(bad), "{bad}");
        }
        assert!(!url_ok(&format!(
            "https://e.org/{}",
            "x".repeat(MAX_URL_BYTES)
        )));
    }
}
