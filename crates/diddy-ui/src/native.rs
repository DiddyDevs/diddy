//! What the system of a phone does for Diddy instead of Diddy itself. The app for that system
//! sets [`Native`]; everywhere else it is absent, and nothing here does anything.

use std::ops::Range;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use gpui::{
    AnyWindowHandle, App, Bounds, Context, Focusable as _, Global, Hsla, IntoElement, NativeView,
    Pixels, Point, SharedString, Styled as _, SystemNotification, TextInputAction, WeakEntity,
    Window, canvas, deferred,
};

use crate::components::TextInput;
use crate::phone_alerts::Access;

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

    /// Whether it belongs to a form that a password manager fills in.
    fn in_form(self) -> bool {
        matches!(
            self,
            Self::Username | Self::Password | Self::NewPassword | Self::Email | Self::Code
        )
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

/// A field of a sign-in as it is drawn now, for the system's own field in its place.
#[derive(Clone, Debug)]
pub struct FormField {
    pub id: u64,
    pub kind: FieldKind,
    /// Shows bullets.
    pub secret: bool,
    pub label: SharedString,
    pub text: SharedString,
    /// In UTF-16 units.
    pub selection: Range<usize>,
    pub focused: bool,
    /// In the window.
    pub bounds: Bounds<Pixels>,
    /// What the return key says.
    pub action: TextInputAction,
}

pub type IconAnswer = Box<dyn FnOnce(Result<(), String>)>;

/// A notification with what only a phone's system does with it.
#[derive(Clone, Debug)]
pub struct Notice {
    pub notification: SystemNotification,
    /// Those with the same one are stacked.
    pub thread: SharedString,
    /// A file in [`crate::phone_alerts::SoundFolder`].
    pub sound: Option<String>,
    /// Also shown while the app is on the screen, which does not show it itself.
    pub in_front: bool,
}

#[derive(Clone, PartialEq)]
pub enum AudioChoice {
    Discover,
    Input(Option<String>),
    Automatic,
    Receiver,
    Speaker,
    External,
}

#[derive(PartialEq)]
pub struct AudioRow {
    pub label: String,
    pub choice: AudioChoice,
    pub active: bool,
    pub detail: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Native {
    pub finish_audio_selection: fn(),
    pub audio_rows: fn() -> Vec<AudioRow>,
    pub choose_audio: fn(AudioChoice) -> Result<(), String>,
    pub route_picker: fn(&mut Window, &mut App) -> Option<NativeView>,
    pub haptic: fn(Haptic),
    /// Keeps the screen from dimming and locking while `true`. The system does not undo it by
    /// itself.
    pub keep_screen_on: fn(bool),
    /// The focused field takes `kind` of text, secret if it shows bullets.
    pub field: fn(kind: FieldKind, secret: bool),
    /// The fields of a sign-in on the screen, each time the window was drawn. The system answers
    /// with [`type_into_field`], [`focus_field`] and [`enter_field`].
    pub form: fn(&[FormField]),
    /// Opens the system's menu for the text of the focused field.
    pub edit_menu: fn(EditMenu),
    /// Whether the system shows 16:00 rather than 4:00 PM.
    pub hour24: fn() -> bool,
    /// Whether the user asked the system for less motion.
    pub reduce_motion: fn() -> bool,
    /// Shows a notification in place of the one with its tag. GPUI's calls take it back and say
    /// that it was tapped.
    pub notify: fn(&Notice),
    /// Plays a foreground notification through the system's sound service.
    pub play_alert: fn(&Path),
    /// The number on the app's icon, none for 0.
    pub badge: fn(u64),
    /// Whether the user allows notifications, after the system asked them if `ask` is set.
    pub notification_access: fn(ask: bool) -> Pin<Box<dyn Future<Output = Access>>>,
    /// Opens the page about this app's notifications in the system's settings.
    pub open_notification_settings: fn(),
    /// Changes the app icon on the home screen by the ID of [`crate::app_icon`], `None` back to
    /// the one the app came with, and tells what came of it.
    pub set_app_icon: fn(Option<&'static str>, IconAnswer),
    /// The system's own bar with these tabs, for this window. It is asked for whenever it is
    /// drawn, and answers a finger with [`choose_tab`]. `None` where the system has no bar of
    /// glass.
    pub tab_bar: fn(&TabBar, &mut Window, &mut App) -> Option<NativeView>,
    /// The system's glass with a name of its own, asked for whenever it is drawn. As a button it
    /// answers a finger with [`press_glass`]. `None` where the system has no glass.
    pub glass: fn(&'static str, &Glass, &mut Window, &mut App) -> Option<NativeView>,
}

impl Global for Native {}

/// A picture in the system's tab bar.
#[derive(Clone, Debug, PartialEq)]
pub enum TabPicture {
    /// A PNG in the colour of the bar.
    Glyph(Arc<Vec<u8>>),
    /// A PNG in its own colours.
    Photo(Arc<Vec<u8>>),
    /// Letters on a disc, for someone without a picture.
    Letters {
        text: SharedString,
        disc: Hsla,
        color: Hsla,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SystemTab {
    /// Only read out.
    pub label: SharedString,
    pub picture: TabPicture,
    /// While it is the one on screen.
    pub selected: TabPicture,
    pub badge: Option<SharedString>,
}

/// The tab bar as the system is to show it.
#[derive(Clone, Debug, PartialEq)]
pub struct TabBar {
    pub tabs: Vec<SystemTab>,
    pub selected: usize,
    pub dark: bool,
    pub tint: Hsla,
    pub badge: Hsla,
    /// Pixels of the pictures to a point.
    pub scale: f32,
    /// How wide a picture is, in points.
    pub picture: f32,
    /// The space beside and under the place the bar is given, up to the edges of the screen: the
    /// system's bar expects to have all of it and places itself in there.
    pub side: f32,
    pub under: f32,
}

/// Glass of the system.
#[derive(Clone, Debug, PartialEq)]
pub struct Glass {
    /// Of its corners in points, `None` for as round as it is high.
    pub radius: Option<f32>,
    pub dark: bool,
    /// What makes it a button. One name is a button always or never.
    pub button: Option<GlassButton>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlassButton {
    /// A media viewer fades its controls with the rest of the bars.
    pub opacity: f32,
    /// Only read out.
    pub label: SharedString,
    /// A PNG, of which the shape counts.
    pub picture: Arc<Vec<u8>>,
    /// Pixels of the picture to a point.
    pub scale: f32,
    pub tint: Hsla,
    pub enabled: bool,
}

/// A finger pressed the button of glass with this name.
pub fn press_glass(id: &'static str, cx: &mut App) {
    crate::views::phone::glass::pressed(id, cx);
}

/// A finger chose the tab at `index` in the system's bar.
pub fn choose_tab(index: usize, cx: &mut App) {
    crate::views::phone::choose_tab(index, cx);
}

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

/// The fields of a sign-in that were drawn last, and those of the frame that is being drawn.
#[derive(Default)]
struct Form {
    shown: Vec<(u64, WeakEntity<TextInput>, AnyWindowHandle)>,
    drawing: Vec<(FormField, WeakEntity<TextInput>, AnyWindowHandle)>,
}

impl Global for Form {}

/// Notes that a field is being drawn, if the system has to know it as one of its own.
pub(crate) fn drawing_field(
    input: WeakEntity<TextInput>,
    window: AnyWindowHandle,
    cx: &mut App,
    field: impl FnOnce(&App) -> FormField,
    kind: FieldKind,
) {
    if kind.in_form() && native(cx).is_some() {
        let field = field(cx);
        let drawing = &mut cx.default_global::<Form>().drawing;
        drawing.push((field, input, window));
    }
}

/// Tells the system which fields of a sign-in there are, after everything else was drawn, dialogs
/// included. For the window's outermost element.
pub(crate) fn follow_drawing(cx: &App) -> Option<impl IntoElement> {
    native(cx)?;
    let last = canvas(|_, _, _| {}, |_, (), _, cx| window_drawn(cx)).absolute();
    Some(deferred(last).with_priority(usize::MAX))
}

fn window_drawn(cx: &mut App) {
    let Some(native) = native(cx) else {
        return;
    };
    let form = cx.default_global::<Form>();
    if form.drawing.is_empty() && form.shown.is_empty() {
        return;
    }
    let drawn = std::mem::take(&mut form.drawing);
    form.shown = drawn
        .iter()
        .map(|(field, input, window)| (field.id, input.clone(), *window))
        .collect();
    let fields: Vec<FormField> = drawn.into_iter().map(|(field, ..)| field).collect();
    (native.form)(&fields);
}

fn with_field(
    id: u64,
    cx: &mut App,
    change: impl FnOnce(&mut TextInput, &mut Window, &mut Context<TextInput>),
) {
    let shown = &cx.default_global::<Form>().shown;
    let Some((_, field, window)) = shown.iter().find(|(known, ..)| *known == id).cloned() else {
        return;
    };
    window
        .update(cx, |_, window, cx| {
            field.update(cx, |field, cx| change(field, window, cx))
        })
        .ok();
}

/// The system's field holds `text` now: somebody typed, or a password manager filled it in.
pub fn type_into_field(id: u64, text: &str, selection: Range<usize>, cx: &mut App) {
    with_field(id, cx, |field, window, cx| {
        field.take_typed(text, selection, window, cx)
    });
}

/// The system gave the keyboard to this field.
pub fn focus_field(id: u64, cx: &mut App) {
    with_field(id, cx, |field, window, cx| {
        window.focus(&field.focus_handle(cx), cx)
    });
}

/// The return key was pressed in this field.
pub fn enter_field(id: u64, cx: &mut App) {
    with_field(id, cx, |field, _, cx| field.press_enter(cx));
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
    fn a_form_has_what_password_managers_fill_in() {
        use FieldKind::*;
        for kind in [Username, Password, NewPassword, Email, Code] {
            assert!(kind.in_form(), "{kind:?}");
        }
        for kind in [Prose, Name, Search, Address, Exact] {
            assert!(!kind.in_form(), "{kind:?}");
        }
    }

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
