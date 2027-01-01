//! The keyboard shortcuts as the settings list them. Bound keys are read from the keymap, so
//! that the list cannot disagree with them and has only what this system has.

use diddy_i18n::t_mark;
use gpui::{Action, Keymap, Keystroke};

use crate::components::keys_label;
use crate::views::{
    ExitFormatting, FindMessages, FormatBold, FormatCode, FormatCodeBlock, FormatHeading1,
    FormatHeading2, FormatHeading3, FormatItalic, FormatOrderedList, FormatQuote, FormatSpoiler,
    FormatStrike, FormatUnderline, FormatUnorderedList, NextRoom, NextUnreadRoom, OpenSettings,
    OpenShortcuts, PreviousRoom, PreviousUnreadRoom, ToggleMicrophone, ToggleQuickSearch,
    ToggleSound,
};
use crate::{GoBack, GoForward, LargerText, ResetText, SmallerText};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    General,
    Rooms,
    Messages,
    Formatting,
    Calls,
}

impl Section {
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::Rooms,
        Self::Messages,
        Self::Formatting,
        Self::Calls,
    ];

    pub fn title_key(self) -> &'static str {
        match self {
            Self::General => t_mark!("General"),
            Self::Rooms => t_mark!("Rooms"),
            Self::Messages => t_mark!("Messages"),
            Self::Formatting => t_mark!("Formatting"),
            Self::Calls => t_mark!("Calls"),
        }
    }
}

/// Where the keys of a shortcut come from.
#[derive(Clone, Copy)]
pub enum Keys {
    /// The keymap, for the action.
    Bound(fn() -> Box<dyn Action>),
    /// A keystroke that a view handles itself.
    Fixed(&'static str),
    /// Send and new line, which follow "Enter Starts a New Line".
    Send,
    NewLine,
    /// The picture viewer's copy and save, with ⌘ on a Mac and Ctrl elsewhere. Copying is not
    /// offered in a browser.
    CopyPicture,
    SavePicture,
}

pub struct Shortcut {
    pub section: Section,
    pub title: &'static str,
    pub keys: Keys,
}

const fn shortcut(section: Section, title: &'static str, keys: Keys) -> Shortcut {
    Shortcut {
        section,
        title,
        keys,
    }
}

const fn bound(section: Section, title: &'static str, action: fn() -> Box<dyn Action>) -> Shortcut {
    shortcut(section, title, Keys::Bound(action))
}

/// In the order of the list. The formats have the names of their toolbar buttons.
pub const SHORTCUTS: &[Shortcut] = {
    use Section::{Calls, Formatting, General, Messages, Rooms};
    &[
        bound(General, t_mark!("Quick switcher"), || {
            Box::new(ToggleQuickSearch)
        }),
        bound(General, t_mark!("Search Messages"), || {
            Box::new(FindMessages)
        }),
        bound(General, t_mark!("Settings"), || Box::new(OpenSettings)),
        bound(General, t_mark!("Keyboard Shortcuts"), || {
            Box::new(OpenShortcuts)
        }),
        bound(General, t_mark!("Larger text"), || Box::new(LargerText)),
        bound(General, t_mark!("Smaller text"), || Box::new(SmallerText)),
        bound(General, t_mark!("Normal text size"), || Box::new(ResetText)),
        bound(Rooms, t_mark!("Next room"), || Box::new(NextRoom)),
        bound(Rooms, t_mark!("Previous room"), || Box::new(PreviousRoom)),
        bound(Rooms, t_mark!("Next unread room"), || {
            Box::new(NextUnreadRoom)
        }),
        bound(Rooms, t_mark!("Previous unread room"), || {
            Box::new(PreviousUnreadRoom)
        }),
        bound(Rooms, t_mark!("Back"), || Box::new(GoBack)),
        bound(Rooms, t_mark!("Forward"), || Box::new(GoForward)),
        shortcut(
            Messages,
            t_mark!("Edit the last message"),
            Keys::Fixed("up"),
        ),
        shortcut(Messages, t_mark!("Mark as Read"), Keys::Fixed("escape")),
        shortcut(Messages, t_mark!("Send"), Keys::Send),
        shortcut(Messages, t_mark!("New line"), Keys::NewLine),
        shortcut(Messages, t_mark!("Copy Picture"), Keys::CopyPicture),
        shortcut(Messages, t_mark!("Download"), Keys::SavePicture),
        bound(Formatting, t_mark!("Bold"), || Box::new(FormatBold)),
        bound(Formatting, t_mark!("Italic"), || Box::new(FormatItalic)),
        bound(Formatting, t_mark!("Underline"), || {
            Box::new(FormatUnderline)
        }),
        bound(Formatting, t_mark!("Strike Through"), || {
            Box::new(FormatStrike)
        }),
        bound(Formatting, t_mark!("Inline Code"), || Box::new(FormatCode)),
        bound(Formatting, t_mark!("Spoiler"), || Box::new(FormatSpoiler)),
        bound(Formatting, t_mark!("Block Quote"), || Box::new(FormatQuote)),
        bound(Formatting, t_mark!("Block Code"), || {
            Box::new(FormatCodeBlock)
        }),
        bound(Formatting, t_mark!("Ordered List"), || {
            Box::new(FormatOrderedList)
        }),
        bound(Formatting, t_mark!("Unordered List"), || {
            Box::new(FormatUnorderedList)
        }),
        bound(Formatting, t_mark!("Heading 1"), || {
            Box::new(FormatHeading1)
        }),
        bound(Formatting, t_mark!("Heading 2"), || {
            Box::new(FormatHeading2)
        }),
        bound(Formatting, t_mark!("Heading 3"), || {
            Box::new(FormatHeading3)
        }),
        bound(Formatting, t_mark!("Leave formatting"), || {
            Box::new(ExitFormatting)
        }),
        bound(Calls, t_mark!("Turn the microphone on or off"), || {
            Box::new(ToggleMicrophone)
        }),
        bound(Calls, t_mark!("Turn the sound on or off"), || {
            Box::new(ToggleSound)
        }),
    ]
};

/// The keystrokes that send a message and start a new line in the message field. `plain_sends`
/// says whether Enter by itself sends; `mac` whether the field sends with ⌘ rather than Ctrl.
fn send_and_new_line(plain_sends: bool, mac: bool) -> (&'static str, &'static str) {
    if plain_sends {
        ("enter", "shift-enter")
    } else if mac {
        ("cmd-enter", "enter")
    } else {
        ("ctrl-enter", "enter")
    }
}

/// `mac` on a Mac, `other` elsewhere: what `Modifiers::secondary` goes by.
fn secondary(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

/// How the keys read, or `None` where this system has none. Of several bindings the first is
/// shown.
pub fn label(keymap: &Keymap, keys: Keys, plain_sends: bool) -> Option<String> {
    let apple = cfg!(any(target_os = "macos", target_os = "ios"));
    // The field of an iPad sends with Ctrl, as its key bindings say.
    let (send, new_line) = send_and_new_line(plain_sends, cfg!(target_os = "macos"));
    let written = |keystroke: &'static str| {
        Keystroke::parse(keystroke)
            .ok()
            .map(|key| keys_label(&key.modifiers, &key.key, apple))
    };
    match keys {
        Keys::Bound(action) => {
            let action = action();
            let binding = keymap.bindings_for_action(&*action).next()?;
            let keys: Vec<_> = binding
                .keystrokes()
                .iter()
                .map(|key| keys_label(key.modifiers(), key.key(), apple))
                .collect();
            Some(keys.join(" "))
        }
        Keys::Fixed(keystroke) => written(keystroke),
        Keys::Send => written(send),
        Keys::NewLine => written(new_line),
        Keys::CopyPicture => {
            written(secondary("cmd-c", "ctrl-c")).filter(|_| crate::copy_picture::COPIES_PICTURES)
        }
        Keys::SavePicture => written(secondary("cmd-s", "ctrl-s")),
    }
}

#[cfg(test)]
mod tests {
    use gpui::KeyBinding;

    use super::*;

    /// The keys this crate binds; the desktop app adds its own for the settings.
    fn own_bindings() -> Vec<KeyBinding> {
        let mut bindings = crate::key_bindings();
        bindings.extend(crate::views::call_key_bindings());
        bindings.extend(crate::views::composer_key_bindings());
        bindings
    }

    #[test]
    fn every_bound_key_is_listed() {
        for binding in own_bindings() {
            let listed = SHORTCUTS.iter().any(|shortcut| match shortcut.keys {
                Keys::Bound(action) => action().partial_eq(binding.action()),
                _ => false,
            });
            assert!(listed, "{}", binding.action().name());
        }
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn every_listed_action_has_a_key() {
        let keymap = Keymap::new(own_bindings());
        for shortcut in SHORTCUTS {
            let Keys::Bound(action) = shortcut.keys else {
                continue;
            };
            // Bound by the desktop app.
            if action().partial_eq(&OpenSettings) {
                continue;
            }
            assert!(
                label(&keymap, shortcut.keys, true).is_some(),
                "{}",
                shortcut.title
            );
        }
    }

    #[test]
    fn no_title_is_twice_in_a_section() {
        for (index, shortcut) in SHORTCUTS.iter().enumerate() {
            let twice = SHORTCUTS[..index]
                .iter()
                .any(|other| other.section == shortcut.section && other.title == shortcut.title);
            assert!(!twice, "{}", shortcut.title);
        }
    }

    #[test]
    fn the_first_spelling_of_a_key_is_shown() {
        let keymap = Keymap::new(own_bindings());
        let larger = label(&keymap, Keys::Bound(|| Box::new(LargerText)), true);
        let expected = if cfg!(target_os = "macos") {
            "⌘+"
        } else {
            "Ctrl++"
        };
        assert_eq!(larger.as_deref(), Some(expected));
        // An action nothing binds has no row.
        assert_eq!(
            label(
                &Keymap::new(Vec::new()),
                Keys::Bound(|| Box::new(GoBack)),
                true
            ),
            None
        );
    }

    #[test]
    fn send_and_new_line_follow_the_setting() {
        assert_eq!(send_and_new_line(true, false), ("enter", "shift-enter"));
        assert_eq!(send_and_new_line(true, true), ("enter", "shift-enter"));
        assert_eq!(send_and_new_line(false, false), ("ctrl-enter", "enter"));
        assert_eq!(send_and_new_line(false, true), ("cmd-enter", "enter"));
        let keymap = Keymap::new(Vec::new());
        assert!(label(&keymap, Keys::Send, false).is_some());
        assert!(label(&keymap, Keys::NewLine, true).is_some());
    }
}
