//! The parts the pages next to the chat share: the header, the column, cards
//! and list rows, filter chips, the search field and the states of a list that
//! has nothing to show yet.

use diddy_core::RoomSummary;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Div, ElementId, Entity, FontWeight, Hsla, Pixels, SharedString, Stateful, div,
    px,
};

use super::settings::cells::{RADIUS, pt};
use super::sidebar::HEADER_HEIGHT;
use crate::components::press::rounded_press_mark;
use crate::components::{
    Avatar, Button, EmptyState, FieldFrame, TextInput, focus, h_flex, icon, skeleton, v_flex,
};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// The widest a page's column gets: lines stay short enough to read.
pub const CONTENT_WIDTH: f32 = 860.;

/// The header of a page, as high as the room header: the icon and title at
/// the start. Add the page's actions as further children.
pub fn page_header(
    glyph: Icon,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    if crate::state::on_phone(cx) {
        return super::phone::nav_bar(title, Vec::new(), theme.window, theme);
    }
    h_flex()
        .h(px(HEADER_HEIGHT))
        .flex_none()
        .pl(px(16.))
        .pr(px(8.))
        .gap(px(12.))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .size(px(36.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::ROW)
                .bg(theme.foreground.opacity(0.06))
                .child(icon(glyph, px(20.))),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(fs(font_size::CALLOUT))
                        .line_height(fs(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.into()),
                )
                .children(subtitle.map(|subtitle| {
                    div()
                        .truncate()
                        .text_size(fs(font_size::CAPTION))
                        .line_height(fs(16.))
                        .text_color(theme.muted_foreground)
                        .child(subtitle)
                })),
        )
}

pub fn page_body(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(16.))
        .pt(px(16.))
        .pb(page_foot())
}

/// The room left free under what a page scrolls.
pub fn page_foot() -> Pixels {
    px(48.) + super::phone::insets().bottom
}

/// The column inside [`page_body`]: its full width, up to [`CONTENT_WIDTH`]
/// and centred beyond that.
pub fn page_column() -> Div {
    v_flex().w_full().max_w(px(CONTENT_WIDTH)).mx_auto()
}

/// A small label above a field or a group of choices.
pub fn field_label(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .child(text.into())
}

/// The title of a part of a page ("Featured Spaces", a room with results).
pub fn section_title(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(fs(font_size::CALLOUT))
        .line_height(fs(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// The surface the entries of a list sit on. Rows inside keep a little room
/// to its edge, so their hover fill has round corners of its own.
pub fn card(theme: &Theme) -> Div {
    match theme.cell {
        Some(cell) => v_flex().rounded(px(RADIUS)).bg(cell),
        None => v_flex().rounded(radius::ROW).bg(theme.surface_variant),
    }
}

/// A [`card`] around [`list_row`]s.
pub fn list_card(theme: &Theme) -> Div {
    card(theme).p(px(4.)).gap(px(2.))
}

/// The part of a [`list_card`] around one of its rows, for a list that builds only the rows on
/// screen. `first` and `last` say which ends of the card the row is at.
pub fn list_card_slice(theme: &Theme, first: bool, last: bool) -> Div {
    let (fill, corner) = match theme.cell {
        Some(cell) => (cell, px(RADIUS)),
        None => (theme.surface_variant, radius::ROW),
    };
    v_flex()
        .bg(fill)
        .px(px(4.))
        .pb(px(2.))
        .when(first, |el| el.pt(px(4.)).rounded_t(corner))
        .when(last, |el| el.pb(px(4.)).rounded_b(corner))
}

/// One clickable entry of a [`list_card`].
pub fn list_row(id: impl Into<ElementId>, theme: &Theme) -> Stateful<Div> {
    let hover = theme.list_hover;
    let row = h_flex()
        .id(id)
        .w_full()
        .px(px(8.))
        .py(px(8.))
        .gap(px(12.))
        .rounded(radius::SMALL)
        .cursor_pointer()
        .hover(move |el| el.bg(hover));
    let row = row.when(theme.cell.is_some(), |el| {
        el.relative()
            .min_h(px(TOUCH_TARGET))
            .rounded(px(16.))
            .child(rounded_press_mark(px(16.), theme.ghost_active))
    });
    focus::control(row, theme)
}

/// The colour family of a chip or a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Critical,
}

impl Tone {
    /// Fill and text colour.
    pub fn colors(self, theme: &Theme) -> (Hsla, Hsla) {
        match self {
            Tone::Accent => (theme.primary_container, theme.primary_on_container),
            Tone::Critical => (theme.critical_container, theme.critical_on_container),
        }
    }
}

/// A filter chip: outlined, or filled in `tone` while selected.
pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    tone: Tone,
    theme: &Theme,
) -> Stateful<Div> {
    let (fill, text, line) = if selected {
        let (fill, text) = tone.colors(theme);
        (fill, text, text.opacity(0.35))
    } else {
        (
            gpui::transparent_black(),
            theme.foreground.opacity(0.85),
            theme.foreground.opacity(0.14),
        )
    };
    let hover = theme.list_hover;
    let chip = h_flex()
        .id(id)
        .flex_none()
        .h(fs(28.))
        .px(px(12.))
        .gap(px(6.))
        .rounded_full()
        .border_1()
        .border_color(line)
        .bg(fill)
        .text_color(text)
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(!selected, |el| el.hover(move |el| el.bg(hover)))
        .child(label.into());
    let chip = chip.when(theme.cell.is_some(), |el| {
        el.relative()
            .min_h(px(TOUCH_TARGET))
            .border_0()
            .bg(if selected { fill } else { theme.secondary })
            .text_size(pt(15.))
            .child(rounded_press_mark(px(22.), theme.ghost_active))
    });
    focus::control(chip, theme)
}

/// A small filled pill that opens something, as "Select Rooms" or the order
/// button.
pub fn pill(id: impl Into<ElementId>, theme: &Theme) -> Stateful<Div> {
    let hover = theme.secondary_hover;
    let pill = h_flex()
        .id(id)
        .flex_none()
        .h(fs(28.))
        .px(px(12.))
        .gap(px(6.))
        .rounded_full()
        .bg(theme.secondary)
        .text_color(theme.foreground)
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |el| el.bg(hover));
    let pill = pill.when(theme.cell.is_some(), |el| {
        el.relative()
            .min_h(px(TOUCH_TARGET))
            .text_size(pt(15.))
            .max_w_full()
            .child(rounded_press_mark(px(22.), theme.ghost_active))
    });
    focus::control(pill, theme)
}

/// A search field: one frame with a magnifier, `input` and `trailing`. The
/// input has to be [`TextInput::bare`].
pub fn search_field(
    input: &Entity<TextInput>,
    trailing: Option<AnyElement>,
    theme: &Theme,
) -> FieldFrame {
    if theme.cell.is_some() {
        return FieldFrame::new(
            input.clone(),
            super::phone::search_field(theme)
                .flex_none()
                .pr(px(6.))
                .child(div().flex_1().min_w_0().child(input.clone()))
                .children(trailing),
        );
    }
    FieldFrame::new(
        input.clone(),
        h_flex()
            .flex_none()
            .h(fs(40.))
            .pl(px(12.))
            .pr(px(6.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .bg(theme.input_background)
            .child(icon(Icon::Search, px(16.)).color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().child(input.clone()))
            .children(trailing),
    )
}

/// A rounded box of text in `tone`, for what went wrong.
pub fn note(tone: Tone, theme: &Theme) -> Div {
    let (fill, text) = tone.colors(theme);
    v_flex()
        .gap(px(4.))
        .p(px(12.))
        .rounded(radius::ROW)
        .bg(fill)
        .text_color(text)
        .text_size(fs(font_size::BODY))
}

/// A page or list that could not be loaded: what happened and a button that
/// tries again.
pub fn error_state(
    title: impl Into<SharedString>,
    error: impl Into<SharedString>,
    retry: Button,
) -> AnyElement {
    EmptyState::new(Icon::Warning, title)
        .text(error)
        .action(retry)
        .into_any_element()
}

/// Grey rows in the place of a list that is still loading.
pub fn skeleton_rows(count: usize, theme: &Theme) -> Div {
    list_card(theme).children((0..count).map(|index| {
        // Uneven lengths look like text.
        let line = 220. + ((index * 97) % 180) as f32;
        h_flex()
            .px(px(8.))
            .py(px(8.))
            .gap(px(12.))
            .child(skeleton(px(32.), px(32.), theme))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(skeleton(px(120.), px(10.), theme))
                    .child(skeleton(px(line), px(10.), theme)),
            )
    }))
}

/// The room's picture, or the icon of its kind.
pub fn room_avatar(
    room: Option<&RoomSummary>,
    name: &str,
    room_id: &str,
    size: f32,
    theme: &Theme,
) -> AnyElement {
    match room {
        Some(room) if room.is_direct || room.avatar_url.is_some() => Avatar::new(name.to_owned())
            .seed(
                room.dm_user_id
                    .clone()
                    .unwrap_or_else(|| room_id.to_owned()),
            )
            .image(
                room.avatar_url
                    .clone()
                    .or_else(|| room.partner_avatar(None).map(str::to_owned)),
            )
            .tinted()
            .radius(radius::SMALL)
            .size(px(size))
            .into_any_element(),
        _ => div()
            .size(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SMALL)
            .bg(theme.foreground.opacity(0.07))
            .child(icon(
                match room.map(|room| (room.is_encrypted, room.is_public)) {
                    Some((_, true)) => Icon::HashGlobe,
                    Some((true, false)) => Icon::HashLock,
                    _ => Icon::Hash,
                },
                px((size * 0.6).round()),
            ))
            .into_any_element(),
    }
}
