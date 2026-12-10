//! The sign-in screens: the previous client's card and its field helpers.
//!
//! Lndr2501/diddy wraps its login, registration and password-reset pages in
//! one card (`cinny/src/app/pages/auth/styles.css.ts`): 460 px wide, 20 px
//! radius, a 54 px header with the logo and the app name, and a 402 px column
//! with 32/16/44 px padding and 44 px between its sections. The helpers here
//! build that card and the pieces inside it (issue #45).

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, ParentElement, Pixels,
    SharedString, Stateful, Styled, Window, div, px, svg,
};

use crate::assets::LOGO_MARK;
use crate::components::{Glyph, h_flex, v_flex};
use crate::theme::{self, ActiveTheme as _};

/// What Diddy says about itself under the sign-in card, on the welcome page
/// and in About.
pub const TAGLINE: &str = "Pure Rust. Blazing Fast. No Rug.";

/// Width of the sign-in card (folds `AuthCard` maxWidth).
pub const CARD_WIDTH: Pixels = px(460.);
/// Width of the form column inside the card.
pub const CONTENT_WIDTH: Pixels = px(402.);
/// Height of the card header.
pub const HEADER_HEIGHT: Pixels = px(54.);

/// The whole page: the centred card, the footer links under it.
pub fn page(cx: &App, header_right: AnyElement, content: Div) -> Stateful<Div> {
    let theme = cx.theme();
    v_flex()
        .id("auth-page")
        .size_full()
        .bg(theme.window)
        .items_center()
        .justify_center()
        .gap(px(16.))
        .overflow_y_scroll()
        .child(card(cx, header_right, content))
        .child(footer(cx))
}

fn card(cx: &App, header_right: AnyElement, content: Div) -> Div {
    let theme = cx.theme();
    v_flex()
        .w(CARD_WIDTH)
        .rounded(theme::radius::CARD_AUTH)
        .bg(theme.background)
        .border_1()
        .border_color(theme.card_line)
        .shadow(vec![gpui::BoxShadow {
            color: theme.shadow,
            offset: gpui::point(px(0.), px(4.)),
            blur_radius: px(12.),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(header(cx, header_right))
        .child(
            div().w_full().child(
                div()
                    .w(CONTENT_WIDTH)
                    .mx_auto()
                    .px(px(16.))
                    .pt(px(32.))
                    .pb(px(44.))
                    .child(content),
            ),
        )
}

fn header(cx: &App, right: AnyElement) -> Div {
    let theme = cx.theme();
    h_flex()
        .h(HEADER_HEIGHT)
        .px(px(16.))
        .gap(px(12.))
        .border_b_1()
        .border_color(theme.card_line)
        // The previous client's logo: a pink disc with the white mark. Its
        // bundled svg uses a gradient GPUI does not render, so the disc is
        // drawn here and the mark on top of it.
        .child(
            div()
                .w(px(48.))
                .h(px(48.))
                .rounded_full()
                .bg(gpui::rgb(0xf0439c))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(LOGO_MARK)
                        .size(px(28.))
                        .text_color(gpui::rgb(0xffffff)),
                ),
        )
        .child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("Diddy"),
        )
        .child(div().flex_1())
        .child(right)
}

fn footer(cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .gap(px(16.))
        .pb(px(8.))
        .text_size(px(13.))
        .text_color(theme.foreground)
        .child(TAGLINE)
        .child(format!("v{}", env!("CARGO_PKG_VERSION")))
        .child("Powered by Matrix")
}

/// A label above a control, 4 px apart (folds field groups).
pub fn field(label: impl Into<SharedString>, control: Div) -> Div {
    let label: SharedString = label.into();
    v_flex()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .child(control)
}

/// The grey row the previous client's inputs sit in: 48 px high, 10 px
/// radius, no border. `trailing` is the icon button at its right end.
pub fn input_row(cx: &App, input: impl IntoElement, trailing: Option<AnyElement>) -> Div {
    let theme = cx.theme();
    let mut row = h_flex()
        .h(px(48.))
        .rounded(theme::radius::CONTROL)
        .bg(theme.input_background)
        .overflow_hidden()
        .child(div().flex_1().child(input));
    if let Some(trailing) = trailing {
        row = row.child(trailing);
    }
    row
}

/// The icon button at the right end of an [`input_row`]: filled like the row,
/// 26 px (32 px for the homeserver picker in the previous client).
pub fn row_button(
    id: impl Into<ElementId>,
    size: Pixels,
    hover: Hsla,
    glyph: Glyph,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(size)
        .h(size)
        .mr(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .child(glyph)
        .on_click(move |event, window, cx| on_click(event, window, cx))
}

/// The page heading ("Login", "Create an account"): 22 px semibold.
pub fn heading(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .text_size(px(22.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// The "OR" line between two ways of signing in.
pub fn or_divider(cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .items_center()
        .gap(px(16.))
        .child(div().flex_1().h(px(1.)).bg(theme.card_line))
        .child(
            div()
                .text_size(px(15.))
                .text_color(theme.foreground)
                .child("OR"),
        )
        .child(div().flex_1().h(px(1.)).bg(theme.card_line))
}

/// A small text link in `color` ("Forget Password?", "Log in").
pub fn text_link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .text_size(px(12.))
        .text_color(color)
        .cursor_pointer()
        .child(label.into())
        .on_click(move |event, window, cx| on_click(event, window, cx))
}
