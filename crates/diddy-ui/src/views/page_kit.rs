//! Pieces the full-width pages share (message search, the inbox pages,
//! Explore): the header with its close button, the centred content column,
//! the small labels, filter chips, notes and the empty-page hero of the
//! previous client.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, Window,
    div, px,
};

use super::sidebar::HEADER_HEIGHT;
use crate::components::{Tooltip, h_flex, icon, icon_20, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};

/// The content column is at most this wide, as the previous client's
/// `PageContentCenter`.
pub const CONTENT_WIDTH: f32 = 868.;

/// The page header: icon and title in the middle, a close button at the end.
pub fn page_header(
    id: &'static str,
    glyph: Icon,
    title: impl Into<SharedString>,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let hover = theme.list_hover;
    h_flex()
        .h(px(HEADER_HEIGHT))
        .flex_none()
        .pl(px(16.))
        .pr(px(8.))
        .gap(px(8.))
        .border_b_1()
        .border_color(theme.border)
        .child(div().flex_1())
        .child(icon_20(glyph))
        .child(
            div()
                .truncate()
                .text_size(px(font_size::HEADLINE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            h_flex().flex_1().justify_end().child(
                div()
                    .id(id)
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(radius::CONTROL)
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .tooltip(|_, cx| Tooltip::text("Close", cx))
                    .child(icon(Icon::Cross, px(20.)))
                    .on_click(on_close),
            ),
        )
}

/// The scrolling body of a page, with its content centred.
pub fn page_body(id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).flex_1().min_h_0().overflow_y_scroll()
}

/// The centred column inside [`page_body`].
pub fn page_column() -> Div {
    v_flex()
        .w_full()
        .max_w(px(CONTENT_WIDTH))
        .mx_auto()
        .px(px(24.))
        .pt(px(16.))
        .pb(px(32.))
}

/// A small label above a field or a row of chips ("Filter", "Search").
pub fn field_label(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .text_size(px(font_size::CAPTION))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground.opacity(0.8))
        .child(text.into())
}

/// A section title ("Results for …", "Primary").
pub fn section_title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(font_size::HEADLINE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// A filter chip: outlined, or filled in `tone` with a check when selected.
pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    tone: Tone,
    theme: &Theme,
) -> Stateful<Div> {
    let (fill, text, line) = if selected {
        let (fill, text) = tone.colors(theme);
        (fill, text, fill)
    } else {
        (
            gpui::transparent_black(),
            theme.foreground,
            theme.foreground.opacity(0.15),
        )
    };
    let hover = theme.list_hover;
    h_flex()
        .id(id)
        .flex_none()
        .h(px(28.))
        .px(px(10.))
        .gap(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(line)
        .bg(fill)
        .text_color(text)
        .text_size(px(font_size::CAPTION))
        .cursor_pointer()
        .when(!selected, |el| el.hover(move |el| el.bg(hover)))
        .children(selected.then(|| icon(Icon::Check, px(14.))))
        .child(label.into())
}

/// The colour family of a chip or a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Success,
    Warning,
    Critical,
}

impl Tone {
    /// Fill and text colour.
    pub fn colors(self, theme: &Theme) -> (Hsla, Hsla) {
        match self {
            Tone::Success => (theme.success_container, theme.success_on_container),
            Tone::Warning => (theme.warning.opacity(0.18), theme.foreground),
            Tone::Critical => (theme.critical_container, theme.critical_on_container),
        }
    }
}

/// A rounded box of text in `tone`, for empty results and errors.
pub fn note(tone: Tone, theme: &Theme) -> Div {
    let (fill, text) = tone.colors(theme);
    v_flex()
        .gap(px(4.))
        .p(px(12.))
        .rounded(radius::ROW)
        .bg(fill)
        .text_color(text)
        .text_size(px(font_size::BODY))
}

/// The card every listed message or invite sits on.
pub fn card(theme: &Theme) -> Div {
    v_flex()
        .p(px(16.))
        .rounded(radius::ROW)
        .bg(theme.surface_variant)
        .border_1()
        .border_color(theme.surface_variant_line)
}

/// The big icon, title and line of a page with nothing to show yet.
pub fn hero(
    glyph: Icon,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    theme: &Theme,
) -> AnyElement {
    v_flex()
        .items_center()
        .gap(px(8.))
        .py(px(48.))
        .px(px(16.))
        .child(icon(glyph, px(48.)).color(theme.foreground.opacity(0.7)))
        .child(
            div()
                .text_size(px(font_size::TITLE2))
                .font_weight(FontWeight::SEMIBOLD)
                .text_center()
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(360.))
                .text_size(px(font_size::BODY))
                .text_color(theme.muted_foreground)
                .text_center()
                .child(text.into()),
        )
        .into_any_element()
}
