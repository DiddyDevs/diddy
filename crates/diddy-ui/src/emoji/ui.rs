//! What the emoji and the sticker board are both made of.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, FontWeight, Hsla, ImageSource, Rems,
    RenderImage, SharedString, Stateful, Window, div, px,
};

use crate::components::{FieldFrame, TextInput, Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{Theme, font_size, fs, radius};

/// Both boards are this wide at 100 % text: nine emoji and their margins.
pub(super) const BOARD_WIDTH: f32 = 348.;

/// As wide as the sheet it is on when that is on a phone.
pub(super) fn board(theme: &Theme) -> Div {
    let board = v_flex();
    if theme.cell.is_some() {
        board.w_full()
    } else {
        board.w(fs(BOARD_WIDTH))
    }
}

/// The surface a board floats on when nothing else gives it one.
pub(super) fn frame(board: Div, theme: &Theme) -> Div {
    if theme.cell.is_some() {
        return board;
    }
    div()
        .rounded(radius::PANEL)
        .overflow_hidden()
        .border_1()
        .border_color(theme.rim)
        .bg(theme.menu)
        .shadow(theme.shadow_2())
        .child(board)
}

/// The search field on top of a board.
pub(super) fn search_field(
    input: Entity<TextInput>,
    clear: Option<AnyElement>,
    theme: &Theme,
) -> impl IntoElement + use<> {
    let row = h_flex()
        .h(fs(34.))
        .pl(px(10.))
        .pr(px(6.))
        .gap(px(8.))
        .rounded(radius::CONTROL)
        .bg(theme.input_background)
        .child(icon(Icon::Search, px(16.)).color(theme.muted_foreground))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(fs(font_size::BODY))
                .child(input.clone()),
        )
        .children(clear);
    div()
        .flex_none()
        .px(px(8.))
        .pt(px(8.))
        .child(FieldFrame::new(input, row))
}

/// The row of section buttons; it scrolls sideways when there are many packs.
pub(super) fn button_row(
    id: &'static str,
    buttons: Vec<AnyElement>,
    theme: &Theme,
) -> impl IntoElement + use<> {
    h_flex()
        .id(id)
        .flex_none()
        .w_full()
        .overflow_x_scroll()
        .px(px(8.))
        .py(px(4.))
        .gap(px(2.))
        .border_b_1()
        .border_color(theme.border)
        .children(buttons)
}

/// A section button that shows the picture of its pack.
pub(super) fn picture_button(
    id: impl Into<ElementId>,
    picture: Option<Arc<RenderImage>>,
    fallback: Icon,
    label: impl Into<SharedString>,
    active: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let label = label.into();
    let (hover, chosen): (Hsla, Hsla) = (theme.ghost_hover, theme.list_active);
    let button = div()
        .id(id)
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::SMALL)
        .cursor_pointer()
        .when(active, |el| el.bg(chosen))
        .hover(move |el| el.bg(hover))
        .tooltip(move |_, cx| Tooltip::text(label.clone(), cx))
        .on_click(on_click)
        .child(match picture {
            Some(image) => crate::theme::img(ImageSource::from(image))
                .size(px(20.))
                .rounded(px(4.))
                .into_any_element(),
            None => icon(fallback, px(20.)).into_any_element(),
        });
    focus::control(button, theme).into_any_element()
}

/// A button that is one emoji.
pub(super) fn glyph_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    active: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let (hover, chosen) = (theme.ghost_hover, theme.list_active);
    let button = div()
        .id(id)
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::SMALL)
        .cursor_pointer()
        .text_size(fs(18.))
        .line_height(fs(24.))
        .when(active, |el| el.bg(chosen))
        .hover(move |el| el.bg(hover))
        .child(glyph);
    focus::control(button, theme)
}

/// The name over a section of the list.
pub(super) fn section_title(title: SharedString, height: Rems, theme: &Theme) -> AnyElement {
    h_flex()
        .h(height)
        .w_full()
        .items_end()
        .px(px(12.))
        .pb(px(4.))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(fs(font_size::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(title),
        )
        .into_any_element()
}
