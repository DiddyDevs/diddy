//! A right-click menu floating above everything else, drawn like the previous
//! client's menus (`features/room-nav/RoomNavItem.tsx`): groups of 32 px rows
//! split by hairlines, each row with its label and an optional 16 px icon at
//! the end, accent and red ("danger") rows, about 160 px wide. Text is
//! folds `T300` (13 px).

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnchoredPositionMode, AnyElement, App, ClickEvent, Hsla, IntoElement, Keystroke, ParentElement,
    Pixels, Point, RenderOnce, SharedString, Styled, Subscription, Window, anchored, deferred, div,
    point, prelude::*, px,
};

use super::{h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme, Theme, font_size, radius};

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// Width of the previous client's menus; longer labels make the menu wider,
/// up to [`MAX_WIDTH`].
pub const MENU_WIDTH: Pixels = px(160.);
const MAX_WIDTH: Pixels = px(320.);
const ITEM_HEIGHT: Pixels = px(32.);
/// Folds `R300` as the previous client sets it (`config.css.ts`).
const ITEM_RADIUS: Pixels = px(6.);
/// Padding around each group and the gap between its rows (folds `S100`).
const GROUP_PADDING: Pixels = px(4.);
/// Gap between a row and the menu it opens beside it (folds `PopOut`
/// `offset={5}` of `RoomNotificationSwitcher.tsx`).
const SUBMENU_GAP: Pixels = px(5.);

/// The colour of a row: folds' `Surface`, `Primary` and `Critical` menu items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Default,
    /// "Invite": the accent colour.
    Accent,
    /// "Leave Room": red.
    Danger,
}

struct Item {
    label: SharedString,
    shortcut: Option<SharedString>,
    icon: Option<Icon>,
    checked: bool,
    tone: Tone,
    disabled: bool,
    /// A click runs the handler and leaves the menu open.
    keeps_open: bool,
    /// Drawn as pressed, while the menu it opened is shown.
    pressed: bool,
    /// Its icon is drawn filled (the star of a favourite).
    filled: bool,
    /// A menu shown beside the row, to its right.
    submenu: Option<AnyElement>,
    handler: Handler,
}

enum Entry {
    Item(Item),
    Separator,
}

/// Rendered by its owner while open; closes itself through `on_dismiss` after
/// a click on an item or anywhere outside it, or on Escape.
///
/// Rows are added with [`item`](Self::item) or
/// [`item_with_icon`](Self::item_with_icon); [`accent`](Self::accent),
/// [`danger`](Self::danger), [`checked`](Self::checked) and
/// [`disabled`](Self::disabled) change the row added last.
#[derive(IntoElement)]
pub struct ContextMenu {
    position: Point<Pixels>,
    max_width: Pixels,
    /// Exactly this wide, for a menu that hangs under a field of its own width.
    width: Option<Pixels>,
    header: Option<AnyElement>,
    entries: Vec<Entry>,
    on_dismiss: Dismiss,
    /// The menu's corner at `position`: top left, or bottom left for a menu
    /// that opens upwards.
    above: bool,
    /// `position` is the menu's right corner instead of its left one.
    align_end: bool,
}

impl ContextMenu {
    /// `position` is in window coordinates, usually the mouse-down position.
    pub fn new(
        position: Point<Pixels>,
        on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            position,
            max_width: MAX_WIDTH,
            width: None,
            header: None,
            entries: Vec::new(),
            on_dismiss: Rc::new(on_dismiss),
            above: false,
            align_end: false,
        }
    }

    /// Allows longer labels, such as the introduction in the account menu.
    pub fn max_width(mut self, width: Pixels) -> Self {
        self.max_width = width;
        self
    }

    /// Makes the menu exactly `width` wide, such as the field it hangs under.
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// A row with a label and an optional shortcut text at the end.
    pub fn item(
        mut self,
        label: impl Into<SharedString>,
        shortcut: Option<SharedString>,
        disabled: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.entries.push(Entry::Item(Item {
            label: label.into(),
            shortcut,
            icon: None,
            checked: false,
            tone: Tone::Default,
            disabled,
            keeps_open: false,
            pressed: false,
            filled: false,
            submenu: None,
            handler: Rc::new(handler),
        }));
        self
    }

    /// A row with a label and a 16 px icon at the end, as every row of the
    /// previous client's menus has.
    pub fn item_with_icon(
        mut self,
        label: impl Into<SharedString>,
        icon: Icon,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.entries.push(Entry::Item(Item {
            label: label.into(),
            shortcut: None,
            icon: Some(icon),
            checked: false,
            tone: Tone::Default,
            disabled: false,
            keeps_open: false,
            pressed: false,
            filled: false,
            submenu: None,
            handler: Rc::new(handler),
        }));
        self
    }

    /// Draws the last row in the accent colour ("Invite").
    pub fn accent(self) -> Self {
        self.with_last(|item| item.tone = Tone::Accent)
    }

    /// Draws the last row in red ("Leave Room").
    pub fn danger(self) -> Self {
        self.with_last(|item| item.tone = Tone::Danger)
    }

    /// Puts a check mark at the end of the last row when `checked`, in place
    /// of its icon.
    pub fn checked(self, checked: bool) -> Self {
        self.with_last(|item| item.checked = checked)
    }

    /// A click on the last row leaves the menu open, for rows that show what
    /// they did ("Join All Rooms") or switch something ("Auto-Join Rooms").
    pub fn keep_open(self) -> Self {
        self.with_last(|item| item.keeps_open = true)
    }

    /// Draws the last row as pressed when `pressed`.
    pub fn pressed(self, pressed: bool) -> Self {
        self.with_last(|item| item.pressed = pressed)
    }

    /// Draws the icon of the last row filled when `filled`.
    pub fn filled(self, filled: bool) -> Self {
        self.with_last(|item| item.filled = filled)
    }

    /// Shows `submenu` beside the last row, its top at the row's top and
    /// 5 px to the right of it, like folds' `PopOut position="Right"`.
    pub fn submenu(self, submenu: impl IntoElement) -> Self {
        let submenu = submenu.into_any_element();
        self.with_last(|item| item.submenu = Some(submenu))
    }

    /// Greys out the last row; it ignores clicks.
    pub fn disabled(self, disabled: bool) -> Self {
        self.with_last(|item| item.disabled = disabled)
    }

    /// A hairline between two groups of rows.
    /// Opens upwards from `position`, as menus above the composer do.
    pub fn above(mut self) -> Self {
        self.above = true;
        self
    }

    /// Ends at `position` instead of starting there, as menus under a button
    /// at the end of a header do.
    pub fn align_end(mut self) -> Self {
        self.align_end = true;
        self
    }

    pub fn separator(mut self) -> Self {
        self.entries.push(Entry::Separator);
        self
    }

    /// A custom row above the items, split from them by a hairline (the
    /// message menu's quick reactions).
    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    fn with_last(mut self, change: impl FnOnce(&mut Item)) -> Self {
        if let Some(Entry::Item(item)) = self.entries.last_mut() {
            change(item);
        }
        self
    }
}

/// The ranges of `is_separator` between separators that hold at least one
/// row: leading, trailing and repeated separators draw nothing.
fn groups(is_separator: &[bool]) -> Vec<Range<usize>> {
    let mut groups = Vec::new();
    let mut start = 0;
    for (ix, separator) in is_separator.iter().copied().chain([true]).enumerate() {
        if separator {
            if ix > start {
                groups.push(start..ix);
            }
            start = ix + 1;
        }
    }
    groups
}

/// Escape alone closes an open menu; with a modifier it is another shortcut.
fn closes_menu(keystroke: &Keystroke) -> bool {
    keystroke.key == "escape" && !keystroke.modifiers.modified()
}

/// Hears Escape while the menu is drawn, wherever the keyboard focus is: the
/// menu takes no focus, so the key would otherwise only reach the view that
/// has it. Kept as the menu's element state, so it goes with the menu.
struct EscapeWatch {
    /// The menu's latest `on_dismiss`.
    dismiss: Rc<RefCell<Dismiss>>,
    _keys: Subscription,
}

impl EscapeWatch {
    fn new(dismiss: Dismiss, window: &Window, cx: &mut App) -> Self {
        let dismiss = Rc::new(RefCell::new(dismiss));
        let current = dismiss.clone();
        let menu_window = window.window_handle();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == menu_window && closes_menu(&event.keystroke) {
                // The Escape closes the menu and nothing else.
                cx.stop_propagation();
                let dismiss = current.borrow().clone();
                dismiss(window, cx);
            }
        });
        Self {
            dismiss,
            _keys: keys,
        }
    }
}

/// Text colour, hover fill and pressed fill of a row.
fn tone_colors(tone: Tone, theme: &Theme) -> (Hsla, Hsla, Hsla) {
    match tone {
        Tone::Default => (theme.foreground, theme.list_hover, theme.ghost_active),
        Tone::Accent => (
            theme.primary,
            theme.primary.opacity(0.1),
            theme.primary.opacity(0.16),
        ),
        Tone::Danger => (
            theme.danger,
            theme.danger.opacity(0.1),
            theme.danger.opacity(0.16),
        ),
    }
}

fn render_item(ix: usize, item: Item, dismiss: Dismiss, theme: &Theme) -> AnyElement {
    let (color, hover, active) = tone_colors(item.tone, theme);
    let trailing = if item.checked {
        Some(Icon::Check)
    } else {
        item.icon
    };
    let handler = item.handler;
    let keeps_open = item.keeps_open;
    h_flex()
        .id(("context-menu-item", ix))
        .relative()
        .h(ITEM_HEIGHT)
        .flex_none()
        .gap(px(8.))
        .px(px(8.))
        .rounded(ITEM_RADIUS)
        .text_color(color)
        .when(item.disabled, |el| el.opacity(0.5))
        .when(item.pressed, |el| el.bg(active))
        .when(!item.disabled, |el| {
            el.cursor_pointer()
                .hover(move |el| el.bg(hover))
                .active(move |el| el.bg(active))
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    handler(event, window, cx);
                    if !keeps_open {
                        dismiss(window, cx);
                    }
                })
        })
        .child(div().flex_1().min_w_0().truncate().child(item.label))
        .children(item.shortcut.map(|keys| {
            div()
                .flex_none()
                .text_color(theme.muted_foreground)
                .child(keys)
        }))
        .children(trailing.map(|glyph| {
            icon(glyph, px(16.))
                .filled(item.filled && !item.checked)
                .color(color)
        }))
        .children(item.submenu.map(|submenu| {
            div().absolute().top_0().left_full().child(
                deferred(
                    anchored()
                        .position_mode(AnchoredPositionMode::Local)
                        .position(point(SUBMENU_GAP, px(0.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(submenu),
                )
                .with_priority(2),
            )
        }))
        .into_any_element()
}

impl RenderOnce for ContextMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        crate::watch_together::cover();
        let theme = cx.theme().clone();
        let dismiss = self.on_dismiss.clone();
        let watch = window.use_keyed_state("context-menu-escape", cx, |window, cx| {
            EscapeWatch::new(dismiss.clone(), window, cx)
        });
        *watch.read(cx).dismiss.borrow_mut() = dismiss.clone();
        let ranges = groups(
            &self
                .entries
                .iter()
                .map(|entry| matches!(entry, Entry::Separator))
                .collect::<Vec<_>>(),
        );
        let mut items: Vec<Option<Item>> = self
            .entries
            .into_iter()
            .map(|entry| match entry {
                Entry::Item(item) => Some(item),
                Entry::Separator => None,
            })
            .collect();
        let hairline = || div().h(px(1.)).flex_none().bg(theme.border);
        let mut body: Vec<AnyElement> = Vec::new();
        if let Some(header) = self.header {
            body.push(div().p(GROUP_PADDING).child(header).into_any_element());
        }
        for range in ranges {
            if !body.is_empty() {
                body.push(hairline().into_any_element());
            }
            let rows = range.filter_map(|ix| {
                let item = items[ix].take()?;
                Some(render_item(ix, item, self.on_dismiss.clone(), &theme))
            });
            body.push(
                v_flex()
                    .p(GROUP_PADDING)
                    .gap(GROUP_PADDING)
                    .children(rows)
                    .into_any_element(),
            );
        }

        deferred(
            anchored()
                .anchor(match (self.above, self.align_end) {
                    (false, false) => gpui::Anchor::TopLeft,
                    (false, true) => gpui::Anchor::TopRight,
                    (true, false) => gpui::Anchor::BottomLeft,
                    (true, true) => gpui::Anchor::BottomRight,
                })
                .position(self.position)
                .snap_to_window_with_margin(px(8.))
                .child(
                    v_flex()
                        .id("context-menu")
                        .occlude()
                        .min_w(self.width.unwrap_or(MENU_WIDTH))
                        .max_w(self.width.unwrap_or(self.max_width))
                        .overflow_hidden()
                        .rounded(radius::ROW)
                        .border_1()
                        .border_color(theme.rim)
                        .bg(theme.menu)
                        .text_color(theme.foreground)
                        .text_size(px(font_size::BODY))
                        .shadow(theme.shadow_2())
                        .on_mouse_down_out(move |_, window, cx| dismiss(window, cx))
                        .children(body),
                ),
        )
        .with_priority(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_between_separators_form_groups() {
        assert_eq!(groups(&[]), Vec::<Range<usize>>::new());
        assert_eq!(groups(&[false, false]), vec![0..2]);
        assert_eq!(groups(&[false, true, false, false]), [0..1, 2..4]);
    }

    #[test]
    fn escape_alone_closes_the_menu() {
        assert!(closes_menu(&Keystroke::parse("escape").unwrap()));
        assert!(!closes_menu(&Keystroke::parse("shift-escape").unwrap()));
        assert!(!closes_menu(&Keystroke::parse("ctrl-escape").unwrap()));
        assert!(!closes_menu(&Keystroke::parse("enter").unwrap()));
    }

    #[test]
    fn stray_separators_draw_nothing() {
        assert_eq!(
            groups(&[true, false, true, true, false, true]),
            [1..2, 4..5]
        );
        assert_eq!(groups(&[true, true]), Vec::<Range<usize>>::new());
    }
}
