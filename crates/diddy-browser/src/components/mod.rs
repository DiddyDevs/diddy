//! The desktop client's widgets, built from `diddy-ui`'s own files. Sharing
//! them by path is for as long as they have no crate of their own.

#[path = "../../../diddy-ui/src/components/blink.rs"]
mod blink;
#[path = "../../../diddy-ui/src/components/button.rs"]
mod button;
#[path = "../../../diddy-ui/src/components/context_menu.rs"]
mod context_menu;
#[path = "../../../diddy-ui/src/components/empty_state.rs"]
mod empty_state;
#[path = "../../../diddy-ui/src/components/field_frame.rs"]
mod field_frame;
#[path = "../../../diddy-ui/src/components/focus.rs"]
pub mod focus;
#[path = "../../../diddy-ui/src/components/icon.rs"]
mod icon;
#[path = "../../../diddy-ui/src/components/icon_button.rs"]
mod icon_button;
#[path = "../../../diddy-ui/src/components/modal.rs"]
mod modal;
#[path = "../../../diddy-ui/src/components/motion.rs"]
pub mod motion;
#[path = "../../../diddy-ui/src/components/spinner.rs"]
mod spinner;
#[path = "../../../diddy-ui/src/components/text_input/mod.rs"]
mod text_input;
#[path = "../../../diddy-ui/src/components/tooltip.rs"]
mod tooltip;
#[path = "../../../diddy-ui/src/components/undo.rs"]
mod undo;
#[path = "../../../diddy-ui/src/components/unread_badge.rs"]
mod unread_badge;

pub use button::{Button, ButtonVariant};
pub use context_menu::ContextMenu;
pub use empty_state::{EmptyState, kbd};
pub use field_frame::FieldFrame;
pub use icon::{Glyph, icon};
pub use icon_button::{IconButton, IconButtonSize};
pub use modal::{Alert, Modal};
pub use spinner::Spinner;
pub use text_input::{InputEvent, TextInput};
pub use tooltip::{Tooltip, cover as cover_tooltips};
pub use unread_badge::unread_badge;

use gpui::{App, Div, KeyBinding, NoAction, Styled, div};

/// Call once at startup, before any [`TextInput`] gets focus.
pub fn init(cx: &mut App, mac: bool) {
    text_input::bind_keys(cx);
    focus::init(cx);
    let input = Some(text_input::CONTEXT);
    // A binding would keep the key from the browser, and only the browser may
    // read the clipboard without asking: it then pastes by itself.
    cx.bind_keys([
        KeyBinding::new("ctrl-v", NoAction {}, input),
        KeyBinding::new("cmd-v", NoAction {}, input),
        KeyBinding::new("shift-insert", NoAction {}, input),
    ]);
    if mac {
        use text_input::{Copy, Cut, End, Home, Redo, SelectAll, Undo, WordLeft, WordRight};
        cx.bind_keys([
            KeyBinding::new("cmd-a", SelectAll, input),
            KeyBinding::new("cmd-c", Copy, input),
            KeyBinding::new("cmd-x", Cut, input),
            KeyBinding::new("cmd-z", Undo, input),
            KeyBinding::new("cmd-shift-z", Redo, input),
            KeyBinding::new("cmd-left", Home, input),
            KeyBinding::new("cmd-right", End, input),
            KeyBinding::new("alt-left", WordLeft, input),
            KeyBinding::new("alt-right", WordRight, input),
        ]);
    }
}

/// A column.
pub fn v_flex() -> Div {
    div().flex().flex_col()
}

/// A row with vertically centred children.
pub fn h_flex() -> Div {
    div().flex().flex_row().items_center()
}
