//! The building blocks of the settings pages and the room settings: the
//! sheet's header, sections, cards and rows, and the controls in them, which
//! are the app's shared components.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Div, ElementId, Entity, FocusHandle, FontWeight, Hsla,
    Pixels, Role, ScrollHandle, SharedString, Stateful, Window, canvas, div, point, px,
};

use super::cells::{self, pt};
use super::search::TitleSearch;
use crate::components::press::rounded_press_mark;
use crate::components::{
    Button, ContextMenu, FieldFrame, IconButton, SegmentedControl, TextInput, Toggle, focus,
    h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::theme::{ActiveTheme as _, Theme, radius};

pub use crate::theme::fs;

thread_local! {
    /// What the settings search looks for while a page is drawn.
    static SEARCH: RefCell<TitleSearch> = RefCell::default();
    /// The top of the first row or heading of the page that matches it.
    static MATCH_TOP: Cell<Option<f32>> = const { Cell::new(None) };
    /// The rows that are watched for the keyboard while a page is built.
    static ROWS: RefCell<Option<Rows>> = const { RefCell::new(None) };
}

/// Marks the rows and headings built from now on whose title matches `query`; the empty
/// query marks none.
pub fn set_search(query: &str) {
    SEARCH.set(TitleSearch::new(query, diddy_i18n::text));
    MATCH_TOP.set(None);
}

/// Where the first marked row or heading of the last frame starts.
pub fn match_top() -> Option<f32> {
    MATCH_TOP.get()
}

fn is_searched(title: &str) -> bool {
    SEARCH.with_borrow(|search| search.finds(title))
}

/// The rows of a page's cards, so that the page can scroll to the one Tab reaches: GPUI moves
/// the focus and leaves the scrolling to us. A sheet keeps them between frames and builds its
/// page within [`follow`].
#[derive(Clone)]
pub struct Rows(Rc<RefCell<RowList>>);

struct RowList {
    /// The sheet, which has the keyboard after a click beside the controls of a row.
    sheet: FocusHandle,
    /// One around each row, in the order they are built.
    handles: Vec<FocusHandle>,
    /// The top and bottom of each, as last drawn.
    spans: Vec<(f32, f32)>,
    /// How many rows the page on screen has.
    built: usize,
    /// What had the focus when the sheet last looked.
    focused: Option<FocusHandle>,
}

impl Rows {
    pub fn new(sheet: FocusHandle) -> Self {
        Self(Rc::new(RefCell::new(RowList {
            sheet,
            handles: Vec::new(),
            spans: Vec::new(),
            built: 0,
            focused: None,
        })))
    }

    /// Whether the keyboard moved the focus since this was last asked.
    pub fn keyboard_moved(&self, window: &Window, cx: &App) -> bool {
        let focused = window.focused(cx);
        let mut list = self.0.borrow_mut();
        if focused == list.focused {
            return false;
        }
        list.focused = focused;
        window.last_input_was_keyboard()
    }

    /// Scrolls `scroll` so that the row with the focus is on screen, as far as the last frame
    /// says where it is. Whether it moved.
    pub fn reveal(&self, scroll: &ScrollHandle, window: &Window, cx: &App) -> bool {
        let list = self.0.borrow();
        let Some(row) = list
            .handles
            .iter()
            .take(list.built)
            .position(|handle| handle.contains_focused(window, cx))
        else {
            return false;
        };
        let page = scroll.bounds();
        let offset = scroll.offset();
        let y = reveal_offset(
            offset.y.into(),
            list.spans[row],
            (page.top().into(), page.bottom().into()),
            scroll.max_offset().y.into(),
        );
        if y == f32::from(offset.y) {
            return false;
        }
        scroll.set_offset(point(offset.x, px(y)));
        true
    }

    /// `row`, watched for the focus.
    fn watch(&self, row: Div, cx: &App) -> Div {
        let mut list = self.0.borrow_mut();
        let index = list.built;
        list.built += 1;
        if index == list.handles.len() {
            list.handles.push(cx.focus_handle());
            list.spans.push((0., 0.));
        }
        let handle = list.handles[index].clone();
        let sheet = list.sheet.clone();
        drop(list);
        let rows = self.clone();
        row.track_focus(&handle)
            // Tracking would give the row the keyboard on a click beside its controls, which
            // takes one more Escape to leave and keeps "/" from the search. This runs after the
            // controls in the row have had their turn, and before GPUI does that.
            .on_any_mouse_down(move |_, window, cx| {
                if !window.default_prevented() {
                    sheet.focus(window, cx);
                    window.prevent_default();
                }
            })
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| {
                        rows.0.borrow_mut().spans[index] =
                            (bounds.top().into(), bounds.bottom().into());
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

/// Builds a page whose card rows are watched by `rows`.
pub fn follow<R>(rows: &Rows, build: impl FnOnce() -> R) -> R {
    rows.0.borrow_mut().built = 0;
    ROWS.set(Some(rows.clone()));
    let built = build();
    ROWS.set(None);
    built
}

/// Where to scroll (an offset of zero or less, at most `max` from it) so that a row from `top`
/// to `bottom` is on the page: not at all if it is, else as little as that takes. A row taller
/// than the page shows its top, unless it fills the page already.
fn reveal_offset(
    offset: f32,
    (top, bottom): (f32, f32),
    (page_top, page_bottom): (f32, f32),
    max: f32,
) -> f32 {
    /// Kept free above and below the row.
    const SPARE: f32 = 16.;
    if top <= page_top && bottom >= page_bottom {
        return offset;
    }
    // How far the row reaches past the top (negative) or the bottom.
    let above = top - (page_top + SPARE);
    let below = bottom - (page_bottom - SPARE);
    let moved = if above < 0. {
        offset - above
    } else if below > 0. {
        offset - below.min(above)
    } else {
        return offset;
    };
    moved.clamp(-max.max(0.), 0.)
}

/// How much of the text colour a settings card mixes into the surface.
const CARD_TINT: f32 = 0.03;

/// Opacity of a row's description (`RowDescription`).
const DESCRIPTION_OPACITY: f32 = 0.65;

pub fn card_fill(theme: &Theme) -> Hsla {
    if let Some(cell) = theme.cell {
        return cell;
    }
    blend(theme.background, theme.foreground, CARD_TINT)
}

/// The text size of a field in the settings, for [`TextInput::text_size`], matching the row labels.
pub fn field_size(cx: &App) -> f32 {
    if crate::state::on_phone(cx) {
        15.5 * 15. / 16.
    } else {
        13.
    }
}

/// Text colour of a row's description.
pub fn description_color(theme: &Theme) -> Hsla {
    theme.foreground.opacity(DESCRIPTION_OPACITY)
}

/// `over` laid on `base` at `alpha`, as one opaque colour (GPUI draws a box
/// shadow under a translucent fill, which CSS does not).
pub fn blend(base: Hsla, over: Hsla, alpha: f32) -> Hsla {
    let (b, o) = (gpui::Rgba::from(base), gpui::Rgba::from(over));
    gpui::Rgba {
        r: b.r + (o.r - b.r) * alpha,
        g: b.g + (o.g - b.g) * alpha,
        b: b.b + (o.b - b.b) * alpha,
        a: 1.,
    }
    .into()
}

/// Width of the centred content column of a page.
pub const COLUMN_WIDTH: f32 = 764.;

/// Room beside the column on the right, which keeps it clear of the close
/// button of the header.
pub const COLUMN_END: f32 = 32.;
/// Margin of the column on both sides.
pub const COLUMN_MARGIN: f32 = 24.;

/// The narrowest the text of a row gets before its control moves below it.
const TEXT_MIN_WIDTH: f32 = 220.;

/// Lays `column` out as the content of a page: centred, at most
/// [`COLUMN_WIDTH`] wide.
pub fn centered(column: gpui::Div) -> gpui::Div {
    h_flex()
        .w_full()
        .items_start()
        .justify_center()
        .pr(px(COLUMN_END))
        .child(column.w(px(COLUMN_WIDTH)).min_w_0().mx(px(COLUMN_MARGIN)))
}

/// The title over a card: grey and small on a phone, as in the system's settings.
#[derive(IntoElement)]
struct Heading {
    title: SharedString,
    /// The search looks for it. Known when the page is built, not when it is drawn.
    searched: bool,
}

impl Heading {
    fn new(title: SharedString) -> Self {
        let searched = is_searched(&title);
        Self { title, searched }
    }
}

impl RenderOnce for Heading {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if crate::state::on_phone(cx) {
            return div()
                .px(px(cells::MARGIN))
                .text_size(pt(13.))
                .line_height(pt(18.))
                .text_color(cx.theme().muted_foreground)
                .child(self.title);
        }
        let heading = div()
            .px(px(2.))
            .text_size(fs(15.))
            .line_height(fs(20.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.title);
        if self.searched {
            mark(cx, heading.rounded(px(4.)))
        } else {
            heading
        }
    }
}

/// A title and, below it, the given elements (usually [`card`]s and
/// [`hint`]s).
pub fn section(title: impl Into<SharedString>, children: Vec<AnyElement>) -> AnyElement {
    v_flex()
        .gap(px(8.))
        .child(Heading::new(title.into()))
        .children(children)
        .into_any_element()
}

/// A section whose title sits beside a control (e.g. the "Badge" legend).
pub fn section_with(
    title: impl Into<SharedString>,
    after: impl IntoElement,
    children: Vec<AnyElement>,
) -> AnyElement {
    v_flex()
        .gap(px(8.))
        .child(
            h_flex()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .pr(px(2.))
                .child(Heading::new(title.into()))
                .child(after),
        )
        .children(children)
        .into_any_element()
}

/// A rounded group of rows. Rows are separated by hairlines.
pub fn card(cx: &App, rows: Vec<AnyElement>) -> AnyElement {
    let theme = cx.theme();
    let mut group = v_flex()
        .w_full()
        .rounded(if theme.cell.is_some() {
            px(cells::RADIUS)
        } else {
            radius::ROW
        })
        .when(theme.cell.is_none(), |el| {
            el.border_1().border_color(theme.border)
        })
        .bg(card_fill(theme))
        .overflow_hidden();
    // The hairlines of iOS start where the text does.
    let inset = px(if theme.cell.is_some() { 16. } else { 0. });
    let watching = ROWS.with_borrow(Clone::clone);
    for (index, row) in rows.into_iter().enumerate() {
        // The hairline overlays the row's top edge instead of adding to its height.
        let row = div().relative().w_full().child(row).when(index > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .top_0()
                    .left(inset)
                    .right_0()
                    .h(px(1.))
                    .bg(theme.border),
            )
        });
        group = group.child(match &watching {
            Some(watching) => watching.watch(row, cx),
            None => row,
        });
    }
    group.into_any_element()
}

/// Small grey text under a card.
pub fn hint(cx: &App, text: impl Into<SharedString>) -> AnyElement {
    let phone = crate::state::on_phone(cx);
    div()
        .px(px(if phone { cells::MARGIN } else { 2. }))
        .text_size(if phone { pt(13.) } else { fs(12.) })
        .line_height(if phone { pt(18.) } else { fs(16.) })
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

/// The title of a row over its description.
fn row_text(cx: &App, title: SharedString, description: Option<SharedString>) -> gpui::Div {
    let theme = cx.theme();
    let phone = crate::state::on_phone(cx);
    let searched = is_searched(&title);
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .map(|el| {
                    if phone {
                        el.text_size(pt(15.5)).line_height(pt(20.))
                    } else {
                        el.text_size(fs(13.))
                            .line_height(fs(18.))
                            .font_weight(FontWeight::MEDIUM)
                    }
                })
                .when(searched, |el| el.text_color(theme.primary))
                .child(title),
        )
        .when_some(description, |el, description| {
            el.child(
                div()
                    .text_size(if phone { pt(13.) } else { fs(12.) })
                    .line_height(if phone { pt(18.) } else { fs(16.) })
                    .text_color(description_color(theme))
                    .child(description),
            )
        })
}

/// Let the control wrap before it would split a long translated word.
fn phone_label_width(title: &str) -> f32 {
    let longest = title
        .split_whitespace()
        .map(|word| word.chars().count())
        .max()
        .unwrap_or(0);
    (longest as f32 * 8.6).max(122.)
}

/// The text of a row and its control, which moves below the text when there
/// is no room beside it.
fn row_head(
    cx: &App,
    before: Option<AnyElement>,
    title: SharedString,
    description: Option<SharedString>,
    after: Option<AnyElement>,
) -> gpui::Div {
    let phone = crate::state::on_phone(cx);
    // Keep explanations across the whole row. A long menu value should
    // wrap below the label before it can squeeze the help into a thin column.
    let (description, note) = if phone && after.is_some() {
        (None, description)
    } else {
        (description, None)
    };
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_x(px(if phone { 10. } else { 16. }))
        .gap_y(px(if phone { 3. } else { 8. }))
        .child(
            h_flex()
                .flex_1()
                .when(phone, |el| {
                    el.flex_basis(pt(phone_label_width(&title)))
                        .min_w_0()
                        .max_w_full()
                })
                .when(!phone, |el| el.min_w(fs(TEXT_MIN_WIDTH)))
                .gap(px(12.))
                .children(before.map(|before| div().flex_none().child(before)))
                .child(row_text(cx, title, description)),
        )
        .children(after.map(|after| div().flex_none().max_w_full().child(after)))
        .children(note.map(|note| {
            div()
                .w_full()
                .text_size(pt(13.))
                .line_height(pt(18.))
                .text_color(description_color(cx.theme()))
                .child(note)
        }))
}

/// A row with its title, tinted if the search looks for it.
pub fn marked(cx: &App, title: &str, row: gpui::Div) -> gpui::Div {
    if is_searched(title) {
        mark(cx, row)
    } else {
        row
    }
}

/// Tints a row or heading the search looks for and remembers where it starts.
fn mark(cx: &App, row: gpui::Div) -> gpui::Div {
    row.relative().bg(cx.theme().primary.opacity(0.08)).child(
        canvas(
            |bounds: Bounds<Pixels>, _, _| {
                if MATCH_TOP.get().is_none() {
                    MATCH_TOP.set(Some(bounds.top().into()));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// A title with an optional description on the left and a control on the
/// right.
pub fn row(
    cx: &App,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    after: Option<AnyElement>,
) -> AnyElement {
    row_between(cx, None, title, description, after)
}

/// A row with something before its title too.
pub fn row_between(
    cx: &App,
    before: Option<AnyElement>,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    after: Option<AnyElement>,
) -> AnyElement {
    let title = title.into();
    let row = v_flex()
        .w_full()
        .justify_center()
        .map(|el| {
            if crate::state::on_phone(cx) {
                el.min_h(px(TOUCH_TARGET)).py(px(6.))
            } else {
                el.min_h(fs(56.)).py(px(12.))
            }
        })
        .px(px(16.))
        .child(row_head(cx, before, title.clone(), description, after));
    marked(cx, &title, row).into_any_element()
}

/// A row with extra content below the title.
pub fn row_with(
    cx: &App,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    after: Option<AnyElement>,
    below: AnyElement,
) -> AnyElement {
    let title = title.into();
    let row = v_flex()
        .w_full()
        .px(px(16.))
        .py(px(12.))
        .gap(px(12.))
        .child(row_head(cx, None, title.clone(), description, after))
        .child(below);
    marked(cx, &title, row).into_any_element()
}

/// Something that is not a titled row, such as an error or a list, with a
/// row's padding.
pub fn padded(child: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .px(px(16.))
        .py(px(12.))
        .child(child)
        .into_any_element()
}

/// A row with a switch.
pub fn switch_row(
    cx: &App,
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    description: Option<&str>,
    on: bool,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let title: SharedString = title.into();
    let description = description.map(|d| SharedString::from(d.to_owned()));
    let toggle = Toggle::new(id, title.clone(), on).on_change(on_change);
    let toggle = match description.clone() {
        Some(description) => toggle.description(description),
        None => toggle,
    };
    row(cx, title, description, Some(toggle.into_any_element()))
}

/// A switch for a row that names it in `label`.
pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    Toggle::new(id, label, on)
        .on_change(on_change)
        .into_any_element()
}

/// How a [`button`] looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Grey, the default.
    Secondary,
    Primary,
    /// The last step of something destructive.
    Critical,
    /// The first step of something destructive.
    CriticalSoft,
    /// No fill, for quiet actions in a row.
    Quiet,
}

fn toned(button: Button, tone: Tone) -> Button {
    match tone {
        Tone::Secondary => button.secondary(),
        Tone::Primary => button.primary(),
        Tone::Critical => button.danger(),
        Tone::CriticalSoft => button.danger_soft(),
        Tone::Quiet => button.ghost(),
    }
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    toned(Button::new(id, label), tone).on_click(on_click)
}

pub fn disabled_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
) -> Button {
    toned(Button::new(id, label), tone).disabled(true)
}

pub fn segmented(
    id: &'static str,
    label: impl Into<SharedString>,
    options: &[&str],
    selected: usize,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let options = options
        .iter()
        .map(|label| SharedString::from(diddy_i18n::text(label).to_string()))
        .collect();
    SegmentedControl::new(id, options, selected)
        .label(label)
        .on_select(on_select)
        .into_any_element()
}

/// What a [`select`] keeps between frames.
#[derive(Default)]
struct Select {
    open: bool,
    /// Where its button is, for the menu under it.
    button: Bounds<Pixels>,
}

/// The height a drop-down's menu scrolls beyond.
const MENU_HEIGHT: f32 = 320.;

/// A button that shows the current value and opens a menu of the others. `title` says what the
/// value is of, for a screen reader.
pub fn select(
    cx: &mut App,
    window: &mut Window,
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    options: &[SharedString],
    selected: usize,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let state = window.use_keyed_state(id.clone(), cx, |_, _| Select::default());
    let Select {
        open,
        button: bounds,
    } = *state.read(cx);
    let label = options
        .get(selected)
        .cloned()
        .unwrap_or_else(|| diddy_i18n::t!("Select").into());
    let title: SharedString = title.into();
    let spoken = SharedString::from(format!("{title}: {label}"));
    let phone = crate::state::on_phone(cx);
    let close = {
        let state = state.clone();
        move |cx: &mut App| {
            state.update(cx, |state, cx| {
                state.open = false;
                cx.notify();
            })
        }
    };
    let menu = open.then(|| {
        let dismiss = close.clone();
        let mut menu = ContextMenu::new(
            point(bounds.right(), bounds.bottom() + px(4.)),
            move |window, cx| {
                // A press on the button closes the menu with its click,
                // which would otherwise open it again.
                if phone
                    || window.last_input_was_keyboard()
                    || !bounds.contains(&window.mouse_position())
                {
                    dismiss(cx)
                }
            },
        )
        .align_end()
        .scrollable(px(MENU_HEIGHT))
        .start_at(selected.min(options.len().saturating_sub(1)));
        let on_select = Rc::new(on_select);
        for (index, option) in options.iter().enumerate() {
            let (on_select, close) = (on_select.clone(), close.clone());
            menu = menu
                .item(option.clone(), None, false, move |_, window, cx| {
                    close(cx);
                    on_select(index, window, cx)
                })
                .checked(index == selected);
        }
        menu
    });
    let measure = state.clone();
    let toggle = state;
    let toggle = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
        toggle.update(cx, |state, cx| {
            state.open = !state.open;
            cx.notify();
        })
    };
    if phone {
        let theme = cx.theme();
        return h_flex()
            .id(SharedString::from(format!("select-{id}")))
            .role(Role::Button)
            .aria_label(spoken)
            .relative()
            .max_w_full()
            .min_w_0()
            .min_h(px(TOUCH_TARGET))
            .gap(px(6.))
            .text_size(pt(16.))
            .line_height(pt(21.))
            .text_color(theme.link)
            .child(rounded_press_mark(px(10.), theme.ghost_active))
            .child(div().min_w_0().child(label))
            .child(icon(Icon::ChevronBottom, px(16.)))
            .on_click(toggle)
            .children(menu)
            .into_any_element();
    }
    let button = div()
        .id(SharedString::from(format!("select-{id}")))
        .relative()
        .flex_none()
        .child(
            Button::new("select-button", label)
                .spoken(spoken)
                .secondary()
                .after(icon(Icon::ChevronBottom, px(16.)))
                .on_click(toggle),
        )
        .child(
            canvas(
                move |bounds, _, cx| measure.update(cx, |state, _| state.button = bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .children(menu);
    // As wide as its value, also where the parent would stretch it.
    h_flex().flex_none().child(button).into_any_element()
}

/// A text field in a settings row.
pub fn field(cx: &App, input: Entity<TextInput>) -> AnyElement {
    field_with(cx, input.clone(), input)
}

/// A field row around `content`, whose border follows the focus of `input`
/// (which `content` holds, next to its buttons).
pub fn field_with(cx: &App, input: Entity<TextInput>, content: impl IntoElement) -> AnyElement {
    let theme = cx.theme();
    let row = h_flex()
        .w_full()
        .h(if crate::state::on_phone(cx) {
            gpui::Length::from(px(TOUCH_TARGET))
        } else {
            fs(32.).into()
        })
        .px(px(10.))
        .rounded(if theme.cell.is_some() {
            px(12.)
        } else {
            radius::CONTROL
        })
        .overflow_hidden()
        .bg(theme.secondary)
        .text_size(fs(13.))
        .child(content);
    let row = row.relative().when(crate::state::on_phone(cx), |el| {
        el.child(cells::field_place(&input))
    });
    FieldFrame::new(input, row).into_any_element()
}

/// A row of a sheet's page list: the page's icon and, added by the caller,
/// its name, which `name` repeats for a screen reader.
pub fn nav_row(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    glyph: Icon,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let phone = crate::state::on_phone(cx);
    // Pages open over the list there, so none is the one on screen.
    let selected = selected && !phone;
    let row = h_flex()
        .id(id)
        .role(Role::Button)
        .aria_label(name)
        .aria_selected(selected)
        .flex_none()
        .w_full()
        .min_h(if phone {
            px(TOUCH_TARGET).into()
        } else {
            gpui::Length::from(fs(32.))
        })
        .px(px(if phone { 16. } else { 10. }))
        .py(px(6.))
        .gap(px(if phone { 14. } else { 10. }))
        .when(!phone, |el| {
            el.rounded(radius::ROW).font_weight(FontWeight::MEDIUM)
        })
        .cursor_pointer()
        .when(selected, |el| el.bg(theme.list_active));
    focus::control(row, theme)
        .when(!selected, |el| {
            el.hover(|el| el.bg(theme.list_hover))
                .active(|el| el.bg(theme.ghost_active))
        })
        .child(
            icon(glyph, px(18.))
                .filled(selected)
                .color(theme.foreground.opacity(if selected { 1. } else { 0.75 })),
        )
}

/// The rows of a page list: on a phone a card with hairlines, each row with a chevron.
pub fn nav_group(cx: &App, rows: Vec<AnyElement>) -> AnyElement {
    if !crate::state::on_phone(cx) {
        return v_flex().gap(px(2.)).children(rows).into_any_element();
    }
    let chevron = cx.theme().foreground.opacity(0.3);
    let rows = rows
        .into_iter()
        .map(|row| {
            div()
                .relative()
                .child(row)
                .child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(12.))
                        .child(icon(Icon::ChevronRight, px(16.)).color(chevron)),
                )
                .into_any_element()
        })
        .collect();
    card(cx, rows)
}

/// A button that is only a word, in the bar of a sheet.
pub fn text_button(
    id: &'static str,
    label: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .relative()
        .h(px(TOUCH_TARGET))
        .px(px(10.))
        .text_size(px(17.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.primary)
        .child(rounded_press_mark(px(22.), theme.ghost_active))
        .child(label.into())
}

/// The white sign of a settings page on its coloured square.
pub fn sign(glyph: Icon, color: u32) -> gpui::Div {
    h_flex()
        .flex_none()
        .size(px(cells::SIGN))
        .justify_center()
        .rounded(px(7.))
        .bg(gpui::rgb(color))
        .child(icon(glyph, px(16.)).filled(true).color(gpui::white()))
}

/// Height of a sheet's header.
pub const HEADER_HEIGHT: f32 = 60.;

/// The header of a settings sheet: the page's title over its column, the
/// page's own actions and the close button.
pub fn sheet_header(
    cx: &App,
    title: impl Into<SharedString>,
    actions: Vec<AnyElement>,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let title = h_flex()
        .py(px(8.))
        .gap(px(8.))
        .flex_wrap()
        .child(
            div()
                .flex_1()
                .min_w(fs(160.))
                .truncate()
                .text_size(fs(20.))
                .line_height(fs(28.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .children(actions);
    div()
        .relative()
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .min_h(fs(HEADER_HEIGHT))
        .border_b_1()
        .border_color(theme.border)
        .child(centered(title))
        .child(div().absolute().top(px(12.)).right(px(12.)).child(
            IconButton::new("sheet-close", Icon::Cross, diddy_i18n::t!("Close")).on_click(on_close),
        ))
        .into_any_element()
}

/// An error next to what caused it.
pub fn error_line(cx: &App, text: impl Into<SharedString>) -> AnyElement {
    let color = cx.theme().danger;
    let phone = crate::state::on_phone(cx);
    h_flex()
        .items_start()
        .gap(px(6.))
        .text_size(if phone { pt(13.) } else { fs(12.) })
        .line_height(if phone { pt(18.) } else { fs(16.) })
        .text_color(color)
        .child(
            h_flex()
                .flex_none()
                .h(fs(16.))
                .child(icon(Icon::Warning, px(14.)).color(color)),
        )
        .child(div().flex_1().min_w_0().child(text.into()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::def;

    #[test]
    fn phone_labels_leave_room_for_the_longest_word() {
        assert_eq!(
            phone_label_width("Name"),
            phone_label_width("Send messages")
        );
        assert!(phone_label_width("Benachrichtigungen") > 150.);
        assert_eq!(
            phone_label_width("Neue Berechtigungsstufe"),
            phone_label_width("Berechtigungsstufe")
        );
    }

    #[test]
    fn a_row_on_screen_stays_where_it_is() {
        let page = (100., 600.);
        assert_eq!(reveal_offset(0., (200., 260.), page, 1000.), 0.);
        assert_eq!(reveal_offset(-300., (116., 584.), page, 1000.), -300.);
    }

    #[test]
    fn a_row_off_screen_moves_as_little_as_it_takes() {
        let page = (100., 600.);
        // Below: its bottom comes to lie 16 px above the page's.
        assert_eq!(reveal_offset(0., (700., 760.), page, 1000.), -176.);
        // Half below counts as below.
        assert_eq!(reveal_offset(-50., (570., 630.), page, 1000.), -96.);
        // Above: its top comes to lie 16 px below the page's.
        assert_eq!(reveal_offset(-400., (40., 100.), page, 1000.), -324.);
    }

    #[test]
    fn a_row_does_not_scroll_the_page_past_its_ends() {
        let page = (100., 600.);
        assert_eq!(reveal_offset(0., (700., 760.), page, 100.), -100.);
        assert_eq!(reveal_offset(-10., (90., 150.), page, 100.), 0.);
        assert_eq!(reveal_offset(0., (700., 760.), page, -1.), 0.);
    }

    #[test]
    fn a_row_taller_than_the_page_shows_its_top() {
        let page = (100., 600.);
        assert_eq!(reveal_offset(0., (400., 1200.), page, 2000.), -284.);
        assert_eq!(reveal_offset(-900., (-300., 500.), page, 2000.), -484.);
        // Filling the page, it stays where one scrolled it to.
        assert_eq!(reveal_offset(-500., (0., 800.), page, 2000.), -500.);
    }

    fn hex(color: Hsla) -> u32 {
        let c = gpui::Rgba::from(color);
        let byte = |v: f32| (v * 255.).round() as u32;
        (byte(c.r) << 16) | (byte(c.g) << 8) | byte(c.b)
    }

    #[test]
    fn card_fill_of_the_light_and_dark_themes() {
        assert_eq!(hex(card_fill(&Theme::light(None))), 0xf8f8f8);
        assert_eq!(hex(card_fill(&Theme::dark(None))), 0x2c2c2f);
    }

    #[test]
    fn card_fill_follows_the_theme_surface() {
        // DAAARK: a near-black card on the black page, not a grey slab.
        let daaark = Theme::from_def(def("daaark"), None);
        assert_eq!(hex(card_fill(&daaark)), 0x070707);
        // Silver: a hair darker than its #e7eaee surface.
        let silver = Theme::from_def(def("silver"), None);
        assert_eq!(hex(card_fill(&silver)), 0xe0e3e7);
    }

    #[test]
    fn card_fill_is_opaque_and_stays_close_to_the_surface() {
        for theme in crate::theme_data::THEMES.iter() {
            let theme = Theme::from_def(theme, None);
            let fill = card_fill(&theme);
            assert_eq!(gpui::Rgba::from(fill).a, 1.);
            let (surface, fill) = (gpui::Rgba::from(theme.background), gpui::Rgba::from(fill));
            assert!((surface.r - fill.r).abs() <= 0.03 + 1e-4);
        }
    }
}
