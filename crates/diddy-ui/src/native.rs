//! What the system of a phone does for Diddy instead of Diddy itself. The app for that system
//! sets [`Native`]; everywhere else it is absent, and nothing here does anything.

use std::path::Path;

use gpui::{AnyWindowHandle, App, Bounds, Global, Pixels, Point, WeakEntity};

use crate::components::TextInput;

/// A short tap one feels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Haptic {
    /// Another tab, another value.
    Selection,
    /// A menu lifts off, something is taken hold of.
    Lift,
    /// It worked.
    Success,
    /// It did not.
    Failure,
}

/// What is typed into a field, for the keyboard and the password managers of the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FieldKind {
    /// A message, a description: sentences.
    Prose,
    /// The name of something or someone, such as a room.
    Name,
    /// Something to look for.
    Search,
    /// The user name or address to sign in with.
    Username,
    Password,
    /// The password of a new account, which the system may propose.
    NewPassword,
    Email,
    /// A server or a link.
    Address,
    /// A code that came by mail or from an app.
    Code,
    /// What has to stay letter by letter as it was typed: keys, tokens, IDs, code.
    #[default]
    Exact,
}

impl FieldKind {
    /// Whether the system corrects words here and proposes the next ones.
    pub fn corrects(self) -> bool {
        self == Self::Prose
    }

    pub fn capitals(self) -> gpui::Autocapitalize {
        match self {
            Self::Prose => gpui::Autocapitalize::Sentences,
            Self::Name => gpui::Autocapitalize::Words,
            _ => gpui::Autocapitalize::None,
        }
    }
}

/// What a text field offers for its text, for the menu over it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditMenu {
    /// Where the finger was.
    pub at: Point<Pixels>,
    /// The field; the menu does not cover it.
    pub field: Bounds<Pixels>,
}

pub type IconAnswer = Box<dyn FnOnce(Result<(), String>)>;

#[derive(Clone, Copy)]
pub struct Native {
    pub haptic: fn(Haptic),
    /// The focused field takes `kind` of text, secret if it shows bullets.
    pub field: fn(kind: FieldKind, secret: bool),
    /// Opens the system's menu for the text of the focused field.
    pub edit_menu: fn(EditMenu),
    /// Whether the system shows 16:00 rather than 4:00 PM.
    pub hour24: fn() -> bool,
    /// Whether the user asked the system for less motion.
    pub reduce_motion: fn() -> bool,
    /// The app icon on the home screen by the ID of [`crate::app_icon`], `None` for the one the
    /// app came with.
    pub app_icon: fn() -> Option<String>,
    /// Changes it, `None` back to that one, and tells what came of it.
    pub set_app_icon: fn(Option<&'static str>, IconAnswer),
}

impl Global for Native {}

/// What came of handing a file to the system.
pub type Handed = std::pin::Pin<Box<dyn Future<Output = Result<(), Refused>>>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The user does not let Diddy do this; they can in the system's settings.
    NotAllowed,
    Failed(String),
}

/// How the system passes files on to its other apps.
#[derive(Clone, Copy)]
pub struct Sharing {
    /// Opens the system's sheet for the file, on a tablet at the button `from`. Answers once the
    /// sheet is closed, until when the file has to stay.
    pub share: fn(file: &Path, from: Bounds<Pixels>) -> Handed,
    /// Adds a picture, or a `video`, to the photo library.
    pub save_to_photos: fn(file: &Path, video: bool) -> Handed,
}

impl Global for Sharing {}

/// The fields of a sign-in that were drawn last, for a password manager that fills both.
#[derive(Default)]
struct Credentials(Vec<(FieldKind, WeakEntity<TextInput>, AnyWindowHandle)>);

impl Global for Credentials {}

/// Remembers a field of a sign-in as the one for its kind.
pub(crate) fn offer(
    kind: FieldKind,
    field: WeakEntity<TextInput>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    if matches!(kind, FieldKind::Username | FieldKind::Password) && native(cx).is_some() {
        let fields = &mut cx.default_global::<Credentials>().0;
        fields.retain(|(known, ..)| *known != kind);
        fields.push((kind, field, window));
    }
}

/// Writes what a password manager chose into the field for it.
pub fn fill(kind: FieldKind, text: &str, cx: &mut App) {
    let fields = &cx.default_global::<Credentials>().0;
    let Some((_, field, window)) = fields.iter().find(|(known, ..)| *known == kind).cloned() else {
        return;
    };
    window
        .update(cx, |_, window, cx| {
            field.update(cx, |field, cx| {
                let all = 0..field.value().len();
                field.replace_range(all, text, window, cx);
            })
        })
        .ok();
}

pub(crate) fn native(cx: &App) -> Option<Native> {
    cx.try_global::<Native>().copied()
}

pub(crate) fn haptic(kind: Haptic, cx: &App) {
    if let Some(native) = native(cx) {
        (native.haptic)(kind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_prose_is_corrected_and_only_words_get_capitals() {
        use FieldKind::*;
        for kind in [
            Name,
            Search,
            Username,
            Password,
            NewPassword,
            Email,
            Address,
            Code,
            Exact,
        ] {
            assert!(!kind.corrects(), "{kind:?}");
        }
        assert!(Prose.corrects());
        assert_eq!(Prose.capitals(), gpui::Autocapitalize::Sentences);
        assert_eq!(Name.capitals(), gpui::Autocapitalize::Words);
        for kind in [Username, Password, Address, Exact, Search] {
            assert_eq!(kind.capitals(), gpui::Autocapitalize::None, "{kind:?}");
        }
        // Where nobody said what a field is for, nothing changes what is typed.
        assert_eq!(FieldKind::default(), Exact);
    }
}
