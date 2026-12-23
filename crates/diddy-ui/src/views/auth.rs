use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Div, ElementId, Entity, FontWeight, Hsla, ParentElement,
    Pixels, SharedString, Stateful, Styled, Window, canvas, div, fill, point, px, size, svg,
};

use super::connections::OpenConnectionsMenu;
use super::titlebar;
use crate::assets::LOGO_MARK;
use crate::components::{FieldFrame, Glyph, Spinner, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{self, ActiveTheme as _, fs};

/// What Diddy says about itself under the sign-in card, on the welcome page
/// and in About.
pub const TAGLINE: &str = diddy_i18n::t_mark!("Pure Rust. Blazing Fast. No Rug.");

/// Width of the sign-in card (folds `AuthCard` maxWidth).
pub const CARD_WIDTH: Pixels = px(460.);
/// Width of the form column inside the card.
pub const CONTENT_WIDTH: Pixels = px(402.);
/// Height of the card header.
pub const HEADER_HEIGHT: Pixels = px(54.);

pub const DOT_SPACING: f32 = 40.;
/// Radius of one dot.
const DOT_RADIUS: f32 = 2.;

/// Space kept above and below the card, so it never touches the window edge.
const PAGE_MARGIN: f32 = 16.;

/// `content` centred in the window while it fits, and from the top, scrolled,
/// when the window is shorter. Centring alone (`justify_center` in the scroll
/// container itself) overflows equally at both ends, and the part above the
/// top can never be scrolled to: the card's header was cut off.
fn centred_scroll(content: impl IntoElement) -> Stateful<Div> {
    // Auto margins centre the content in the free space, and are zero when
    // there is none: unlike `justify_center`, nothing is pushed above the top.
    // `flex_none` keeps the content from being squeezed to the window's height.
    v_flex()
        .id("auth-scroll")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .flex_none()
                .my_auto()
                .items_center()
                .gap(px(16.))
                .pt(px(titlebar::top_below_row(PAGE_MARGIN)))
                .pb(px(PAGE_MARGIN))
                .child(content),
        )
}

/// The whole page: the centred card, the footer links under it, on the dots.
pub fn page(cx: &App, header_right: AnyElement, content: Div) -> Stateful<Div> {
    let theme = cx.theme();
    v_flex()
        .id("auth-page")
        .relative()
        .size_full()
        .bg(theme.window)
        .child(dots(theme.window_dot))
        .child(centred_scroll(
            v_flex()
                .items_center()
                .gap(px(16.))
                .child(card(cx, header_right, content))
                .child(footer(cx)),
        ))
}

pub fn splash(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .relative()
        .size_full()
        .bg(theme.window)
        .text_color(theme.foreground)
        .child(dots(theme.window_dot))
        .child(
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(16.))
                .child(Spinner::new().size(px(36.)))
                .child(
                    div()
                        .text_size(fs(15.))
                        .line_height(fs(22.))
                        .child(diddy_i18n::t!("Preparing your login …")),
                )
                .child(connections_button(cx)),
        )
        .child(
            h_flex().flex_none().justify_center().p(px(16.)).child(
                div()
                    .text_size(fs(22.))
                    .line_height(fs(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!("Diddy")),
            ),
        )
}

/// `content` centred on the dotted background, with the page's colours: the
/// connection card of a homeserver that does not answer.
pub fn centred_on_dots(cx: &App, content: Div) -> Div {
    let theme = cx.theme();
    v_flex()
        .relative()
        .size_full()
        .bg(theme.window)
        .text_color(theme.foreground)
        .child(dots(theme.window_dot))
        .child(centred_scroll(div().px(px(20.)).child(content)))
}

pub fn connections_button(cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id("connections")
        .h(px(40.))
        .px(px(16.))
        .gap(px(4.))
        .rounded_full()
        .text_size(fs(12.))
        .line_height(fs(16.))
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(|el| el.bg(theme.ghost_hover))
        .active(|el| el.bg(theme.ghost_active))
        .child(icon(Icon::Link, px(18.)))
        .child(diddy_i18n::t!("Connections"))
        .on_click(|_, window, cx| {
            cx.stop_propagation();
            window.dispatch_action(Box::new(OpenConnectionsMenu), cx);
        })
}

pub fn dot_centers(width: f32, height: f32) -> Vec<(f32, f32)> {
    let half = DOT_SPACING / 2.;
    let along = |extent: f32| {
        (0..)
            .map(move |ix| half + ix as f32 * DOT_SPACING)
            .take_while(move |centre| centre - DOT_RADIUS < extent)
    };
    along(height)
        .flat_map(|y| along(width).map(move |x| (x, y)))
        .collect()
}

/// The dot pattern as a layer behind its parent's children.
fn dots(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            for (x, y) in dot_centers(width, height) {
                let origin = bounds.origin + point(px(x - DOT_RADIUS), px(y - DOT_RADIUS));
                let side = px(2. * DOT_RADIUS);
                window.paint_quad(
                    fill(Bounds::new(origin, size(side, side)), color).corner_radii(px(DOT_RADIUS)),
                );
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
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
                .text_size(fs(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(diddy_i18n::t!("Diddy")),
        )
        .child(div().flex_1())
        .child(right)
}

fn footer(cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .gap(px(16.))
        .pb(px(8.))
        .text_size(fs(13.))
        .text_color(theme.foreground)
        .child(diddy_i18n::text(TAGLINE))
        .child(format!("v{}", env!("CARGO_PKG_VERSION")))
        .child(diddy_i18n::t!("Powered by Matrix"))
}

/// A label above a control, 4 px apart (folds field groups).
pub fn field(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    let label: SharedString = label.into();
    v_flex()
        .gap(px(4.))
        .child(
            div()
                .text_size(fs(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .child(control)
}

pub fn input_row(cx: &App, input: Entity<TextInput>, trailing: Option<AnyElement>) -> FieldFrame {
    let theme = cx.theme();
    let mut row = h_flex()
        .h(px(48.))
        .rounded(theme::radius::CONTROL)
        .bg(theme.input_background)
        .overflow_hidden()
        .child(div().flex_1().child(input.clone()));
    if let Some(trailing) = trailing {
        row = row.child(trailing);
    }
    FieldFrame::new(input, row)
}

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

/// The page heading ("Log In", "Create an account"): 22 px semibold.
pub fn heading(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .text_size(fs(22.))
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
                .text_size(fs(15.))
                .text_color(theme.foreground)
                .child(diddy_i18n::t!("OR")),
        )
        .child(div().flex_1().h(px(1.)).bg(theme.card_line))
}

/// A small text link in `color` ("Forgot Password?", "Log In").
pub fn text_link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .text_size(fs(12.))
        .text_color(color)
        .cursor_pointer()
        .child(label.into())
        .on_click(move |event, window, cx| on_click(event, window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_sit_in_the_middle_of_every_square() {
        assert_eq!(dot_centers(80., 40.), vec![(20., 20.), (60., 20.)]);
    }

    #[test]
    fn dots_cut_by_the_edge_are_kept() {
        // The dot at 100 reaches back to 98, inside a 99 px wide area.
        let row: Vec<f32> = dot_centers(99., 40.).into_iter().map(|(x, _)| x).collect();
        assert_eq!(row, vec![20., 60., 100.]);
        // At 98 px it would be outside.
        assert_eq!(dot_centers(98., 40.).len(), 2);
    }

    #[test]
    fn dots_cover_a_window() {
        assert_eq!(dot_centers(1280., 800.).len(), 32 * 20);
        assert!(dot_centers(0., 0.).is_empty());
    }
}
