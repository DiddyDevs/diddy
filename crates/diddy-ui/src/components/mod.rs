//! Small widgets on top of plain GPUI.

mod avatar;
mod blink;
pub(crate) mod bounce;
mod button;
mod clipboard;
mod context_menu;
mod empty_state;
mod field_frame;
pub mod finger;
pub mod focus;
mod icon;
mod icon_button;
mod keys;
mod modal;
pub mod motion;
pub(crate) mod press;
mod qr_code;
mod segmented;
pub(crate) mod sheet;
pub(crate) mod shifted;
mod spinner;
mod status_menu;
mod text_input;
mod toggle;
mod tooltip;
mod undo;
mod unread_badge;
mod virtual_rows;

pub(crate) use avatar::initials;
pub use avatar::{Avatar, presence_color, status_icon};
pub use button::{Button, ButtonVariant};
pub use clipboard::{ClipboardPaste, too_long_to_paste};
pub use context_menu::ContextMenu;
pub(crate) use context_menu::any_open as any_menu_open;
pub use empty_state::{EmptyState, kbd, skeleton, skeleton_circle};
pub use field_frame::FieldFrame;
pub use icon::{Glyph, icon, icon_20};
pub use icon_button::{IconButton, IconButtonSize};
pub use keys::keys_label;
pub use modal::{Alert, FooterButton, Modal, close_on_escape};
pub use qr_code::qr_code;
pub use segmented::SegmentedControl;
pub use spinner::Spinner;
pub(crate) use status_menu::option as status_option;
pub use status_menu::{
    Account, IdleTracker, STATUS_OPTIONS, StatusMenu, StatusMenuEvent, account_subtitle,
    panel_status,
};
pub use text_input::{
    Copy as InputCopy, Cut as InputCut, InputEvent, Left as InputLeft, MoveDown as InputDown,
    MoveUp as InputUp, Paste as InputPaste, Redo as InputRedo, Right as InputRight,
    SelectAll as InputSelectAll, TextInput, Undo as InputUndo,
};
pub use toggle::Toggle;
pub use tooltip::{Tooltip, cover as cover_tooltips};
pub use unread_badge::{ringed_badge, unread_badge};
pub(crate) use virtual_rows::virtual_rows;

use gpui::{App, Div, Styled, div};

/// Call once at startup, before any [`TextInput`] gets focus.
pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
    focus::init(cx);
}

/// A column.
pub fn v_flex() -> Div {
    div().flex().flex_col()
}

/// A row with vertically centred children.
pub fn h_flex() -> Div {
    div().flex().flex_row().items_center()
}
