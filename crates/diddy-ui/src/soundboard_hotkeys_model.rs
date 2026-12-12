//! Keys that play soundboard clips in a call (#299), as the previous client
//! has them (`plugins/call/soundboardHotkeys.ts`): one key per clip, heard in
//! the window and, if the user wants it, in the background too.
//!
//! Rules:
//! - a key needs a main key the system can name; Escape, Tab, Enter and
//!   Backspace are needed to use the app, and Space alone would press the
//!   focused button;
//! - a key that types text (a letter without Ctrl or the platform key) plays
//!   nothing while a text field has focus, so it never blocks typing;
//! - in the background a key needs Ctrl, Alt or the platform key, or a key
//!   that never types (F13 to F24, Pause, Scroll Lock, Print Screen, Insert);
//! - two clips on one key: the first in the list plays;
//! - a key that is also the push-to-talk or the dictation key is flagged and
//!   never registered system-wide.
//!
//! Pure, so it is tested without a window or a call; `soundboard_hotkeys.rs`
//! wires it to the keys and the call.

use std::collections::HashMap;

use diddy_audio::ClipId;
use gpui::Modifiers;

use crate::push_to_talk_model::{Hotkey, parse_hotkey, system_code, types_text};

/// A clip and its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub id: ClipId,
    pub hotkey: Hotkey,
}

/// The keys of the clips as the library stores them, in the library's order.
/// Entries that do not read as a key are left out.
pub fn bindings<'a>(clips: impl IntoIterator<Item = (ClipId, Option<&'a str>)>) -> Vec<Binding> {
    clips
        .into_iter()
        .filter_map(|(id, stored)| {
            let hotkey = parse_hotkey(stored?)?;
            usable_key(&hotkey.key).then_some(Binding { id, hotkey })
        })
        .collect()
}

/// Keys that need the app to work as it is, as GPUI names them.
const RESERVED: [&str; 4] = ["escape", "tab", "enter", "backspace"];

/// Whether `key` may be the main key of a clip.
pub fn usable_key(key: &str) -> bool {
    !RESERVED.contains(&key) && system_code(key).is_some()
}

/// The key a press records, or `None` for a press that cannot be a clip's
/// key (a modifier alone, a reserved key, Space alone).
pub fn hotkey_from_press(key: &str, modifiers: &Modifiers) -> Option<Hotkey> {
    let key = key.to_ascii_lowercase();
    if !usable_key(&key) {
        return None;
    }
    let hotkey = Hotkey {
        ctrl: modifiers.control,
        alt: modifiers.alt,
        shift: modifiers.shift,
        platform: modifiers.platform,
        key,
    };
    let bare_space = hotkey.key == "space" && !hotkey.ctrl && !hotkey.alt && !hotkey.platform;
    (!bare_space).then_some(hotkey)
}

/// Whether the key types text into a field. On macOS Option types characters
/// too (Option+1 is "¡"), elsewhere Alt does not.
pub fn types_text_in_window(hotkey: &Hotkey, mac: bool) -> bool {
    types_text(&hotkey.key) && !hotkey.ctrl && !hotkey.platform && (!hotkey.alt || mac)
}

/// Whether the system can report the key while Diddy is in the background:
/// with Ctrl, Alt or the platform key, or a key that never types.
pub fn can_be_global(hotkey: &Hotkey) -> bool {
    if !usable_key(&hotkey.key) {
        return false;
    }
    if hotkey.ctrl || hotkey.alt || hotkey.platform {
        return true;
    }
    let function = hotkey
        .key
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| number >= 13);
    function
        || matches!(
            hotkey.key.as_str(),
            "pause" | "scrolllock" | "printscreen" | "insert"
        )
}

/// Keys of other features that a clip's key can clash with.
#[derive(Clone, Debug, Default)]
pub struct Rivals {
    /// The dictation key, while "Detect dictation hotkey" is on.
    pub agent_voice: Option<Hotkey>,
    /// The push-to-talk key, while that input mode is on.
    pub push_to_talk: Option<Hotkey>,
    pub mac: bool,
    /// "Also in the background" is on.
    pub background: bool,
}

/// What is wrong with a clip's key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// Another clip, the first before it in the list, has the same key.
    Duplicate(ClipId),
    /// It is the dictation key too.
    AgentVoice,
    /// It is the push-to-talk key too.
    PushToTalk,
    /// It types text, so it works only while no text field has focus.
    Typing,
    /// "Also in the background" is on, but the system cannot report it.
    NotGlobal,
}

/// The problems of every key, by clip; clips without any are left out. Each
/// duplicate names the first other clip with the same key.
pub fn conflicts(bindings: &[Binding], rivals: &Rivals) -> HashMap<ClipId, Vec<Conflict>> {
    let mut result: HashMap<ClipId, Vec<Conflict>> = HashMap::new();
    for binding in bindings {
        let mut found = Vec::new();
        let first_other = bindings
            .iter()
            .find(|other| other.id != binding.id && other.hotkey == binding.hotkey);
        if let Some(other) = first_other {
            found.push(Conflict::Duplicate(other.id));
        }
        if rivals.agent_voice.as_ref() == Some(&binding.hotkey) {
            found.push(Conflict::AgentVoice);
        }
        if rivals.push_to_talk.as_ref() == Some(&binding.hotkey) {
            found.push(Conflict::PushToTalk);
        }
        if types_text_in_window(&binding.hotkey, rivals.mac) {
            found.push(Conflict::Typing);
        }
        if rivals.background && !can_be_global(&binding.hotkey) {
            found.push(Conflict::NotGlobal);
        }
        if !found.is_empty() {
            result.insert(binding.id, found);
        }
    }
    result
}

/// The sentence that tells the user about `conflict`; `other` is the name of
/// the clip of a duplicate.
pub fn conflict_text(conflict: Conflict, other: Option<&str>) -> String {
    match conflict {
        Conflict::Duplicate(_) => match other {
            Some(name) => format!("“{name}” has the same key; only the first of them plays."),
            None => "Another sound has the same key; only the first of them plays.".to_owned(),
        },
        Conflict::AgentVoice => "This is also the dictation key.".to_owned(),
        Conflict::PushToTalk => "This is also the push-to-talk key.".to_owned(),
        Conflict::Typing => {
            "This key types text, so it plays only while no text field has focus.".to_owned()
        }
        Conflict::NotGlobal => {
            "This key works only in the window. For the background, add Ctrl, Alt or Super, or \
             use a key such as F13 to F24."
                .to_owned()
        }
    }
}

/// The clip whose key this press is: exact modifiers, the first in the list
/// if several share it. A key that types text is ignored while `typing`.
pub fn pick_clip(
    bindings: &[Binding],
    key: &str,
    modifiers: &Modifiers,
    typing: bool,
    mac: bool,
) -> Option<ClipId> {
    bindings
        .iter()
        .find(|binding| binding.hotkey.is_pressed_by(key, modifiers))
        .filter(|binding| !(typing && types_text_in_window(&binding.hotkey, mac)))
        .map(|binding| binding.id)
}

/// The keys to ask the system for, one clip each in the order of the list:
/// those it can report, that no other feature uses and that no earlier clip
/// has taken.
pub fn global_bindings(bindings: &[Binding], rivals: &Rivals) -> Vec<Binding> {
    let mut taken: Vec<&Hotkey> = Vec::new();
    let mut result = Vec::new();
    for binding in bindings {
        let free = can_be_global(&binding.hotkey)
            && rivals.agent_voice.as_ref() != Some(&binding.hotkey)
            && rivals.push_to_talk.as_ref() != Some(&binding.hotkey)
            && !taken.contains(&&binding.hotkey);
        if free {
            taken.push(&binding.hotkey);
            result.push(binding.clone());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> ClipId {
        ClipId::from_u128(n)
    }

    fn binding(n: u128, key: &str) -> Binding {
        Binding {
            id: id(n),
            hotkey: parse_hotkey(key).expect("valid key"),
        }
    }

    fn press(ctrl: bool, alt: bool, shift: bool) -> Modifiers {
        Modifiers {
            control: ctrl,
            alt,
            shift,
            ..Modifiers::default()
        }
    }

    #[test]
    fn stored_keys_that_do_not_read_are_left_out() {
        let found = bindings([
            (id(1), Some("ctrl+1")),
            (id(2), None),
            (id(3), Some("")),
            (id(4), Some("ctrl+escape")),
            (id(5), Some("ctrl+nonsense")),
            (id(6), Some("f13")),
        ]);
        let ids: Vec<_> = found.iter().map(|binding| binding.id).collect();
        assert_eq!(ids, [id(1), id(6)]);
    }

    #[test]
    fn recording_takes_a_main_key_with_its_modifiers() {
        let key = hotkey_from_press("1", &press(true, true, false)).expect("a key");
        assert_eq!(key.to_setting(), "ctrl+alt+1");
        assert_eq!(
            hotkey_from_press("F13", &press(false, false, true)).map(|key| key.to_setting()),
            Some("shift+f13".to_owned())
        );
    }

    #[test]
    fn recording_refuses_keys_the_app_needs() {
        let none = Modifiers::default();
        for key in [
            "escape",
            "tab",
            "enter",
            "backspace",
            "shift",
            "control",
            "",
            "nonsense",
        ] {
            assert_eq!(hotkey_from_press(key, &none), None, "{key}");
        }
        // Space alone would press the focused button.
        assert_eq!(hotkey_from_press("space", &none), None);
        assert_eq!(hotkey_from_press("space", &press(false, false, true)), None);
        assert!(hotkey_from_press("space", &press(true, false, false)).is_some());
    }

    #[test]
    fn letters_type_unless_ctrl_or_the_platform_key_is_held() {
        let typing = |key: &str, mac| types_text_in_window(&parse_hotkey(key).unwrap(), mac);
        assert!(typing("a", false));
        assert!(typing("shift+1", false));
        assert!(typing("space", false));
        assert!(!typing("ctrl+a", false));
        assert!(!typing("super+a", false));
        assert!(!typing("f5", false));
        assert!(!typing("up", false));
        // Option types on macOS only.
        assert!(!typing("alt+1", false));
        assert!(typing("alt+1", true));
    }

    #[test]
    fn the_background_needs_a_modifier_or_a_key_that_never_types() {
        let global = |key: &str| can_be_global(&parse_hotkey(key).unwrap());
        assert!(global("ctrl+1"));
        assert!(global("alt+a"));
        assert!(global("super+f1"));
        assert!(global("f13"));
        assert!(global("f24"));
        assert!(global("pause"));
        assert!(global("insert"));
        assert!(!global("a"));
        assert!(!global("shift+1"));
        assert!(!global("f5"));
        assert!(!global("f12"));
    }

    #[test]
    fn the_first_clip_of_a_shared_key_plays() {
        let list = [
            binding(1, "ctrl+1"),
            binding(2, "ctrl+2"),
            binding(3, "ctrl+1"),
        ];
        let ctrl = press(true, false, false);
        assert_eq!(pick_clip(&list, "1", &ctrl, false, false), Some(id(1)));
        assert_eq!(pick_clip(&list, "2", &ctrl, false, false), Some(id(2)));
        assert_eq!(pick_clip(&list, "3", &ctrl, false, false), None);
        // The modifiers must be exactly these.
        assert_eq!(
            pick_clip(&list, "1", &press(true, true, false), false, false),
            None
        );
        assert_eq!(
            pick_clip(&list, "1", &Modifiers::default(), false, false),
            None
        );
    }

    #[test]
    fn a_typing_key_plays_nothing_in_a_text_field() {
        let list = [binding(1, "x"), binding(2, "ctrl+x"), binding(3, "f5")];
        let none = Modifiers::default();
        assert_eq!(pick_clip(&list, "x", &none, false, false), Some(id(1)));
        assert_eq!(pick_clip(&list, "x", &none, true, false), None);
        assert_eq!(
            pick_clip(&list, "x", &press(true, false, false), true, false),
            Some(id(2))
        );
        assert_eq!(pick_clip(&list, "f5", &none, true, false), Some(id(3)));
    }

    #[test]
    fn duplicates_name_the_first_other_clip() {
        let list = [
            binding(1, "ctrl+1"),
            binding(2, "ctrl+2"),
            binding(3, "ctrl+1"),
        ];
        let found = conflicts(&list, &Rivals::default());
        assert_eq!(found[&id(1)], [Conflict::Duplicate(id(3))]);
        assert_eq!(found[&id(3)], [Conflict::Duplicate(id(1))]);
        assert!(!found.contains_key(&id(2)));
    }

    #[test]
    fn keys_of_other_features_are_flagged() {
        let list = [
            binding(1, "ctrl+shift+space"),
            binding(2, "f14"),
            binding(3, "q"),
        ];
        let rivals = Rivals {
            agent_voice: parse_hotkey("f14"),
            push_to_talk: parse_hotkey("ctrl+shift+space"),
            mac: false,
            background: true,
        };
        let found = conflicts(&list, &rivals);
        assert_eq!(found[&id(1)], [Conflict::PushToTalk]);
        assert_eq!(found[&id(2)], [Conflict::AgentVoice]);
        assert_eq!(found[&id(3)], [Conflict::Typing, Conflict::NotGlobal]);
    }

    #[test]
    fn the_background_is_only_flagged_while_it_is_on() {
        let list = [binding(1, "shift+1")];
        let mut rivals = Rivals::default();
        assert_eq!(conflicts(&list, &rivals)[&id(1)], [Conflict::Typing]);
        rivals.background = true;
        assert_eq!(
            conflicts(&list, &rivals)[&id(1)],
            [Conflict::Typing, Conflict::NotGlobal]
        );
    }

    #[test]
    fn the_system_gets_each_usable_key_once() {
        let list = [
            binding(1, "ctrl+1"),
            binding(2, "ctrl+1"),
            binding(3, "a"),
            binding(4, "ctrl+shift+space"),
            binding(5, "f13"),
            binding(6, "f20"),
        ];
        let rivals = Rivals {
            agent_voice: parse_hotkey("f20"),
            push_to_talk: parse_hotkey("ctrl+shift+space"),
            mac: false,
            background: true,
        };
        let ids: Vec<_> = global_bindings(&list, &rivals)
            .iter()
            .map(|binding| binding.id)
            .collect();
        assert_eq!(ids, [id(1), id(5)]);
    }

    #[test]
    fn conflicts_read_as_sentences() {
        assert_eq!(
            conflict_text(Conflict::Duplicate(id(2)), Some("Airhorn")),
            "“Airhorn” has the same key; only the first of them plays."
        );
        assert!(conflict_text(Conflict::Duplicate(id(2)), None).starts_with("Another sound"));
        assert!(conflict_text(Conflict::PushToTalk, None).contains("push-to-talk"));
        assert!(conflict_text(Conflict::NotGlobal, None).contains("F13"));
    }
}
