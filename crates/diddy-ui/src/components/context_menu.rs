//! A menu floating above everything else: groups of rows split by hairlines,
//! each row with an icon in front of its label and a check mark or a shortcut
//! behind it, accent and red ("danger") rows. The arrow keys, Enter and Escape
//! work wherever the keyboard focus is.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use diddy_core::Presence;
use gpui::{
    AnchoredPositionMode, AnyElement, App, ClickEvent, Context, ElementId, Entity, Hsla,
    IntoElement, Keystroke, Length, ParentElement, Pixels, Point, Rems, RenderOnce, Role,
    ScrollHandle, SharedString, Styled, Subscription, Toggled, Window, anchored, deferred, div,
    point, prelude::*, px,
};

use super::motion::{self, From};
use super::sheet::{self, Pulled, SheetHandle, SheetParts};
use super::{h_flex, icon, kbd, status_icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme, Theme, font_size, fs, radius};

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

pub const MENU_WIDTH: Pixels = px(200.);
const MAX_WIDTH: Pixels = px(320.);
const ITEM_HEIGHT: Rems = fs(32.);
/// Padding around each group.
const GROUP_PADDING: Pixels = px(5.);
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
    /// The mark of a presence in place of the icon.
    presence: Option<Presence>,
    /// A menu shown beside the row, to its right.
    submenu: Option<AnyElement>,
    /// Belongs to the row above it.
    nested: bool,
    handler: Handler,
}

enum Entry {
    Item(Item),
    Separator,
}

/// One of the large buttons side by side at the top of a phone's sheet.
struct Tile {
    label: SharedString,
    icon: Icon,
    keeps_open: bool,
    pressed: bool,
    handler: Handler,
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
    tiles: Vec<Tile>,
    entries: Vec<Entry>,
    on_dismiss: Dismiss,
    /// The menu's corner at `position`: top left, or bottom left for a menu
    /// that opens upwards.
    above: bool,
    /// `position` is the menu's right corner instead of its left one.
    align_end: bool,
    /// A long list without separators scrolls beyond this height.
    max_height: Option<Pixels>,
    /// The row the keyboard starts on.
    start: Option<usize>,
    over_sheet: Option<AnyElement>,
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
            tiles: Vec::new(),
            entries: Vec::new(),
            on_dismiss: Rc::new(on_dismiss),
            above: false,
            align_end: false,
            max_height: None,
            start: None,
            over_sheet: None,
        }
    }

    /// Scrolls a list without separators beyond `height`; the arrow keys
    /// bring the row they are on into view.
    pub fn scrollable(mut self, height: Pixels) -> Self {
        self.max_height = Some(height);
        self
    }

    /// Opens with the keyboard on row `index` (without the separators), such
    /// as the current value of a drop-down.
    pub fn start_at(mut self, index: usize) -> Self {
        self.start = Some(index);
        self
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
            presence: None,
            submenu: None,
            nested: false,
            handler: Rc::new(handler),
        }));
        self
    }

    /// A button above the rows of a phone's sheet. A menu beside a pointer shows none, so only
    /// add one where the window is a phone's.
    pub fn tile(
        mut self,
        label: impl Into<SharedString>,
        icon: Icon,
        keeps_open: bool,
        pressed: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.tiles.push(Tile {
            label: label.into(),
            icon,
            keeps_open,
            pressed,
            handler: Rc::new(handler),
        });
        self
    }

    pub fn item_with_icon(
        self,
        label: impl Into<SharedString>,
        icon: Icon,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.item(label, None, false, handler)
            .with_last(|item| item.icon = Some(icon))
    }

    /// A trailing symbol for a phone action that is text-only in the desktop menu.
    pub fn phone_icon(self, icon: Icon, cx: &App) -> Self {
        if crate::state::on_phone(cx) {
            self.with_last(|item| item.icon = Some(icon))
        } else {
            self
        }
    }

    /// A row for a presence, with its mark where others have an icon.
    pub fn item_with_status(
        self,
        label: impl Into<SharedString>,
        presence: Presence,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.item(label, None, false, handler)
            .with_last(|item| item.presence = Some(presence))
    }

    /// Puts something over the sheet a phone shows the menu as: what the menu is about.
    pub fn above_sheet(mut self, content: impl IntoElement) -> Self {
        self.over_sheet = Some(content.into_any_element());
        self
    }

    /// Shows the key that does the same at the end of the last row.
    pub fn shortcut(self, keys: impl Into<SharedString>) -> Self {
        self.with_last(|item| item.shortcut = Some(keys.into()))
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

    /// A choice of the row above it, set in on the sheet of a phone.
    pub fn nested(self) -> Self {
        self.with_last(|item| item.nested = true)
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

    /// A hairline between two groups of rows.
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
/// What a key does in an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKey {
    Close,
    /// Dismiss without consuming Tab: the surrounding view moves the focus.
    Leave,
    /// Forwards or backwards to the next row.
    Move(bool),
    First,
    Last,
    /// Press the row the keyboard is on.
    Press,
}

/// Escape and the arrows work at once. Enter only when the keyboard is
/// on a row, so that a menu opened with the mouse over the composer does not
/// take a key that was not meant for it.
fn menu_key(keystroke: &Keystroke, on_a_row: bool, has_header: bool) -> Option<MenuKey> {
    // Headers can contain their own tab stops, e.g. accounts in Connections.
    if !has_header && super::focus::tab_direction(keystroke).is_some() {
        return Some(MenuKey::Leave);
    }
    if closes_menu(keystroke) {
        return Some(MenuKey::Close);
    }
    if keystroke.modifiers.modified() {
        return None;
    }
    match keystroke.key.as_str() {
        "down" => Some(MenuKey::Move(true)),
        "up" => Some(MenuKey::Move(false)),
        "home" => Some(MenuKey::First),
        "end" => Some(MenuKey::Last),
        "enter" if on_a_row => Some(MenuKey::Press),
        _ => None,
    }
}

/// The row after (or before) `current` that can be pressed, going around at
/// the ends. Without a current row the first one, or the last one backwards.
fn next_row(current: Option<usize>, pressable: &[bool], forward: bool) -> Option<usize> {
    let count = pressable.len();
    let start = match (current, forward) {
        (Some(ix), true) => ix + 1,
        (Some(ix), false) => ix + count.saturating_sub(1),
        (None, true) => 0,
        (None, false) => count.saturating_sub(1),
    };
    (0..count)
        .map(|step| (start + if forward { step } else { count - step }) % count)
        .find(|ix| pressable[*ix])
}

fn closes_menu(keystroke: &Keystroke) -> bool {
    keystroke.key == "escape" && !keystroke.modifiers.modified()
}

thread_local! {
    /// How many menus are open.
    static OPEN: Cell<usize> = const { Cell::new(0) };
}

/// Whether a menu is open somewhere; tooltips stay away from it then, and what
/// is typed is not for the view behind it.
pub(crate) fn any_open() -> bool {
    OPEN.get() > 0
}

/// Hears the menu's keys while it is drawn, wherever the keyboard focus is:
/// the menu takes no focus, so they would otherwise only reach the view that
/// has it. Kept as the menu's element state, so it goes with the menu.
struct MenuKeys {
    /// The menu's latest `on_dismiss`.
    dismiss: Dismiss,
    has_header: bool,
    /// The menu's latest rows without the separators: what each does, and
    /// whether it leaves the menu open. `None` for a disabled one.
    rows: Vec<Option<(Handler, bool)>>,
    /// The row the keyboard is on.
    current: Option<usize>,
    /// Where a scrollable list is.
    scroll: ScrollHandle,
    /// Which child of that list each row is. Without it the rows are all it
    /// has.
    places: Vec<usize>,
    _keys: Subscription,
}

impl MenuKeys {
    fn new(
        dismiss: Dismiss,
        start: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        OPEN.set(OPEN.get() + 1);
        cx.on_release(|_, _| OPEN.set(OPEN.get().saturating_sub(1)))
            .detach();
        let menu_window = window.window_handle();
        let this = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != menu_window {
                return;
            }
            let Some(this) = this.upgrade() else { return };
            let menu = this.read(cx);
            let Some(key) = menu_key(&event.keystroke, menu.current.is_some(), menu.has_header)
            else {
                return;
            };
            if key != MenuKey::Leave {
                cx.stop_propagation();
            }
            Self::press(&this, key, window, cx);
        });
        let scroll = ScrollHandle::new();
        if let Some(start) = start {
            scroll.scroll_to_item(start);
        }
        Self {
            dismiss,
            has_header: false,
            rows: Vec::new(),
            current: start,
            scroll,
            places: Vec::new(),
            _keys: keys,
        }
    }

    /// Takes over what the menu shows in this frame, and says which row the
    /// keyboard is on.
    fn show(
        &mut self,
        dismiss: Dismiss,
        has_header: bool,
        rows: Vec<Option<(Handler, bool)>>,
    ) -> Option<usize> {
        self.dismiss = dismiss;
        self.has_header = has_header;
        self.rows = rows;
        // The rows can change while the menu is open.
        self.current = self
            .current
            .filter(|ix| self.rows.get(*ix).is_some_and(Option::is_some));
        self.current
    }

    fn press(this: &Entity<Self>, key: MenuKey, window: &mut Window, cx: &mut App) {
        let menu = this.read(cx);
        let dismiss = menu.dismiss.clone();
        let pressable: Vec<bool> = menu.rows.iter().map(Option::is_some).collect();
        let next = match key {
            MenuKey::Close | MenuKey::Leave => return dismiss(window, cx),
            MenuKey::Press => {
                let row = menu.current.and_then(|ix| menu.rows.get(ix).cloned());
                if let Some((handler, keeps_open)) = row.flatten() {
                    handler(&ClickEvent::default(), window, cx);
                    if !keeps_open {
                        dismiss(window, cx);
                    }
                }
                return;
            }
            MenuKey::Move(forward) => next_row(menu.current, &pressable, forward),
            MenuKey::First => next_row(None, &pressable, true),
            MenuKey::Last => next_row(None, &pressable, false),
        };
        this.update(cx, |menu, _| {
            menu.current = next;
            if let Some(row) = next {
                let place = menu.places.get(row).copied().unwrap_or(row);
                menu.scroll.scroll_to_item(place);
            }
        });
        window.refresh();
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

/// What a screen reader takes a row for: one that shows a check mark says that it is on.
fn row_role(checked: bool) -> Role {
    if checked {
        Role::MenuItemCheckBox
    } else {
        Role::MenuItem
    }
}

/// `icons` says whether any row of the menu has an icon: the others then leave
/// room for one, so that all labels start at the same edge.
fn render_item(
    ix: usize,
    item: Item,
    current: bool,
    icons: bool,
    dismiss: Dismiss,
    height: Length,
    theme: &Theme,
) -> AnyElement {
    let (color, hover, active) = tone_colors(item.tone, theme);
    let handler = item.handler;
    let keeps_open = item.keeps_open;
    h_flex()
        .id(("context-menu-item", ix))
        .role(row_role(item.checked))
        .aria_label(item.label.clone())
        .when(item.checked, |el| el.aria_toggled(Toggled::True))
        .relative()
        .h(height)
        .flex_none()
        .gap(px(10.))
        .px(px(8.))
        .rounded(radius::SMALL)
        .text_color(color)
        .when(current, |el| el.bg(hover))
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
        .children(icons.then(|| {
            div()
                .size(px(18.))
                .flex_none()
                .children(item.icon.map(|glyph| {
                    icon(glyph, px(18.))
                        .filled(item.filled)
                        .color(if item.tone == Tone::Default {
                            color.opacity(0.8)
                        } else {
                            color
                        })
                }))
        }))
        .child(div().flex_1().min_w_0().truncate().child(item.label))
        .children(item.shortcut.map(|keys| kbd(keys, theme)))
        .children(
            item.checked
                .then(|| icon(Icon::Check, px(16.)).color(theme.primary)),
        )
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
        crate::plugin_page::cover();
        if crate::state::on_phone(cx) {
            return self.on_phone(window, cx);
        }
        let theme = cx.theme().clone();
        let height: Length = ITEM_HEIGHT.into();
        let dismiss = self.on_dismiss.clone();
        let start = self.start;
        let keys = window.use_keyed_state("context-menu-keys", cx, |window, cx| {
            MenuKeys::new(dismiss.clone(), start, window, cx)
        });
        let rows: Vec<_> = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => {
                    Some((!item.disabled).then(|| (item.handler.clone(), item.keeps_open)))
                }
                Entry::Separator => None,
            })
            .collect();
        let current = keys.update(cx, |keys, _| {
            keys.show(dismiss.clone(), self.header.is_some(), rows)
        });
        let icons = self
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::Item(item) if item.icon.is_some()));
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
        let mut row = 0;
        if let Some(header) = self.header {
            body.push(div().p(GROUP_PADDING).child(header).into_any_element());
        }
        for range in ranges {
            if !body.is_empty() {
                body.push(hairline().into_any_element());
            }
            let rows = range.filter_map(|ix| {
                let item = items[ix].take()?;
                let is_current = current == Some(row);
                row += 1;
                Some(render_item(
                    ix,
                    item,
                    is_current,
                    icons,
                    self.on_dismiss.clone(),
                    height,
                    &theme,
                ))
            });
            let group = v_flex().p(GROUP_PADDING).gap(px(1.)).children(rows);
            body.push(match self.max_height {
                Some(height) => group
                    .id("context-menu-list")
                    .max_h(height)
                    .overflow_y_scroll()
                    .track_scroll(&keys.read(cx).scroll)
                    .into_any_element(),
                None => group.into_any_element(),
            });
        }

        let from = if self.above { From::Below } else { From::Above };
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
                .child(motion::appear(
                    v_flex()
                        .id("context-menu")
                        .role(Role::Menu)
                        .occlude()
                        .min_w(self.width.unwrap_or(MENU_WIDTH))
                        .max_w(self.width.unwrap_or(self.max_width))
                        .overflow_hidden()
                        .rounded(radius::ROW)
                        .border_1()
                        .border_color(theme.rim)
                        .bg(theme.menu)
                        .text_color(theme.foreground)
                        .text_size(fs(font_size::BODY))
                        .shadow(theme.shadow_2())
                        .on_mouse_down_out(move |_, window, cx| dismiss(window, cx))
                        .children(body),
                    "context-menu-appears",
                    motion::QUICK,
                    from,
                )),
        )
        .with_priority(1)
        .into_any_element()
    }
}

/// How high a row is in the sheet of a phone.
const SHEET_ROW: f32 = 47.;
/// The corners of a group of rows and of a tile.
const SHEET_CARD: f32 = 16.;

impl ContextMenu {
    /// A phone shows the menu as a sheet: where a finger is, there is no room for one, and a
    /// menu of that size would cover what it is about. Nothing on it is greyed out, as there is
    /// no pointer that could ask why.
    fn on_phone(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let theme = cx.theme().clone();
        let id = ElementId::from("menu-sheet");
        let handle = SheetHandle::new(&id, window, cx);
        let entries: Vec<_> = self
            .entries
            .into_iter()
            .filter(|entry| !matches!(entry, Entry::Item(item) if item.disabled))
            .collect();
        let separators: Vec<_> = entries
            .iter()
            .map(|entry| matches!(entry, Entry::Separator))
            .collect();
        let mut items: Vec<_> = entries
            .into_iter()
            .map(|entry| match entry {
                Entry::Item(item) => Some(item),
                Entry::Separator => None,
            })
            .collect();
        let dismiss = self.on_dismiss;
        // A keyboard is there too: a small window on a computer looks like a phone.
        let slide_out: Dismiss = {
            let (handle, dismiss) = (handle.clone(), dismiss.clone());
            Rc::new(move |_, cx| handle.close(dismiss.clone(), cx))
        };
        let keys = window.use_keyed_state("menu-sheet-keys", cx, |window, cx| {
            MenuKeys::new(slide_out.clone(), None, window, cx)
        });
        let presses: Vec<_> = items
            .iter()
            .map(|item| {
                let item = item.as_ref()?;
                Some(on_sheet(
                    item.handler.clone(),
                    item.keeps_open,
                    &handle,
                    &dismiss,
                ))
            })
            .collect();
        // The sheet closes itself, so to the keys each row leaves it open.
        let rows = presses.iter().flatten();
        let rows = rows.map(|press| Some((press.clone(), true))).collect();
        let current = keys.update(cx, |keys, _| {
            keys.show(slide_out, self.header.is_some(), rows)
        });

        let mut children: Vec<AnyElement> = Vec::new();
        let mut places = Vec::new();
        if let Some(header) = self.header {
            children.push(
                div()
                    .px(px(4.))
                    .pb(px(10.))
                    .child(header)
                    .into_any_element(),
            );
        }
        if !self.tiles.is_empty() {
            let tiles = self.tiles.into_iter().enumerate().map(|(ix, tile)| {
                let press = on_sheet(tile.handler, tile.keeps_open, &handle, &dismiss);
                sheet_tile(ix, tile.label, tile.icon, tile.pressed, press, &theme)
            });
            children.push(
                h_flex()
                    .flex_none()
                    .gap(px(8.))
                    .pb(px(8.))
                    .children(tiles)
                    .into_any_element(),
            );
        }
        // Each group stands on a card of its own, with hairlines between its rows.
        for (at, range) in groups(&separators).into_iter().enumerate() {
            let mut rows: Vec<AnyElement> = Vec::new();
            for ix in range {
                let (Some(item), Some(press)) = (items[ix].take(), presses[ix].clone()) else {
                    continue;
                };
                if !rows.is_empty() {
                    rows.push(
                        div()
                            .h(px(1.))
                            .ml(px(16.))
                            .flex_none()
                            .bg(theme.foreground.opacity(0.09))
                            .into_any_element(),
                    );
                }
                let is_current = current == Some(places.len());
                places.push(children.len());
                rows.push(sheet_item(ix, item, is_current, press, &theme));
            }
            children.push(
                v_flex()
                    .flex_none()
                    .when(at > 0, |el| el.mt(px(8.)))
                    .rounded(px(SHEET_CARD))
                    .overflow_hidden()
                    .bg(theme.foreground.opacity(0.06))
                    .children(rows)
                    .into_any_element(),
            );
        }
        let scroll = keys.update(cx, |keys, _| {
            keys.places = places;
            keys.scroll.clone()
        });
        let list = v_flex()
            .id("menu-sheet-list")
            .role(Role::Menu)
            .flex_shrink(1.)
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px(px(10.))
            // Not inside: rows that scroll end here, above the round corners of the sheet.
            .mb(px(10.))
            .children(children);
        let size = window.viewport_size();
        let sheet = sheet::sheet(
            div().id(id),
            SheetParts {
                handle,
                pulled: Pulled::AtStart(scroll),
                close: Some(dismiss),
                outside: true,
                full: false,
                above: self.over_sheet,
                background: theme.surface_variant,
                grabber_on_top: false,
                floating: true,
                children: vec![list.into_any_element()],
            },
            window,
            cx,
        );
        // Out of whatever the menu was opened in, which may be cut off or slide.
        deferred(
            anchored()
                .position(point(px(0.), px(0.)))
                .child(div().w(size.width).h(size.height).relative().child(sheet)),
        )
        .with_priority(3)
        .into_any_element()
    }
}

/// What pressing a row of the sheet does. It happens once the sheet is gone, as with the menus
/// of the system: it may open the next one.
fn on_sheet(
    handler: Handler,
    keeps_open: bool,
    handle: &SheetHandle,
    dismiss: &Dismiss,
) -> Handler {
    if keeps_open {
        return handler;
    }
    let (handle, dismiss) = (handle.clone(), dismiss.clone());
    Rc::new(move |event, _, cx| {
        let (event, handler, dismiss) = (event.clone(), handler.clone(), dismiss.clone());
        handle.close(
            Rc::new(move |window, cx| {
                dismiss(window, cx);
                handler(&event, window, cx);
            }),
            cx,
        );
    })
}

/// A row of the sheet.
fn sheet_item(
    ix: usize,
    item: Item,
    is_current: bool,
    press: Handler,
    theme: &Theme,
) -> AnyElement {
    let (color, hover, active) = tone_colors(item.tone, theme);
    // Keep only destructive actions in colour. A check mark carries selection.
    let color = if matches!(item.tone, Tone::Accent) {
        theme.foreground
    } else {
        color
    };
    let glyph = item
        .icon
        .map(|glyph| {
            icon(glyph, px(20.))
                .filled(item.filled)
                .color(color)
                .into_any_element()
        })
        .or(item
            .presence
            .map(|presence| status_icon(presence, px(14.)).into_any_element()));
    h_flex()
        .id(("menu-sheet-item", ix))
        .role(row_role(item.checked))
        .aria_label(item.label.clone())
        .when(item.checked, |el| el.aria_toggled(Toggled::True))
        .relative()
        .min_h(px(SHEET_ROW))
        .py(px(8.))
        .flex_none()
        .gap(px(14.))
        .px(px(16.))
        .when(item.nested, |el| el.pl(px(32.)))
        .text_size(fs(16.))
        .line_height(fs(21.))
        .text_color(color)
        .when(is_current, |el| el.bg(hover))
        .when(item.pressed, |el| el.bg(active))
        .child(div().flex_1().min_w_0().child(item.label))
        .children(
            item.checked
                .then(|| icon(Icon::Check, px(20.)).color(theme.primary)),
        )
        .children(glyph)
        .children(item.submenu)
        .child(super::press::press_mark(theme))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            press(event, window, cx);
        })
        .into_any_element()
}

/// A tile of the sheet: the sign over what it does.
fn sheet_tile(
    ix: usize,
    label: SharedString,
    glyph: Icon,
    pressed: bool,
    press: Handler,
    theme: &Theme,
) -> AnyElement {
    v_flex()
        .id(("menu-sheet-tile", ix))
        .role(Role::MenuItem)
        .aria_label(label.clone())
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(64.))
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(SHEET_CARD))
        .bg(theme.foreground.opacity(if pressed { 0.14 } else { 0.06 }))
        .child(icon(glyph, px(22.)).color(theme.primary))
        .child(
            div()
                .max_w_full()
                .px(px(4.))
                .truncate()
                .text_size(fs(11.5))
                .line_height(fs(15.))
                .child(label),
        )
        .child(super::press::rounded_press_mark(
            px(SHEET_CARD),
            theme.ghost_active,
        ))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            press(event, window, cx);
        })
        .into_any_element()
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
    fn tab_leaves_the_menu_without_pressing_a_row_or_consuming_the_key() {
        for name in ["tab", "shift-tab"] {
            let key = Keystroke::parse(name).unwrap();
            assert_eq!(menu_key(&key, true, false), Some(MenuKey::Leave));
            assert_eq!(menu_key(&key, false, false), Some(MenuKey::Leave));
            assert_eq!(menu_key(&key, true, true), None);
        }
        for name in ["ctrl-tab", "alt-tab"] {
            assert_eq!(
                menu_key(&Keystroke::parse(name).unwrap(), true, false),
                None
            );
        }
    }

    #[test]
    fn the_arrows_skip_disabled_rows_and_go_around() {
        let rows = [false, true, false, true];
        assert_eq!(next_row(None, &rows, true), Some(1));
        assert_eq!(next_row(Some(1), &rows, true), Some(3));
        assert_eq!(next_row(Some(3), &rows, true), Some(1));
        assert_eq!(next_row(None, &rows, false), Some(3));
        assert_eq!(next_row(Some(3), &rows, false), Some(1));
        assert_eq!(next_row(Some(1), &rows, false), Some(3));
        assert_eq!(next_row(None, &[false, false], true), None);
        assert_eq!(next_row(None, &[], false), None);
        assert_eq!(next_row(Some(0), &[true], true), Some(0));
    }

    #[test]
    fn enter_belongs_to_the_menu_once_the_keyboard_is_on_a_row() {
        let key = |name: &'static str, on_a_row| {
            menu_key(&Keystroke::parse(name).unwrap(), on_a_row, false)
        };
        assert_eq!(key("enter", false), None);
        assert_eq!(key("enter", true), Some(MenuKey::Press));
        assert_eq!(key("shift-enter", true), None);
        assert_eq!(key("down", false), Some(MenuKey::Move(true)));
        assert_eq!(key("up", true), Some(MenuKey::Move(false)));
        assert_eq!(key("escape", false), Some(MenuKey::Close));
        assert_eq!(key("a", true), None);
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
