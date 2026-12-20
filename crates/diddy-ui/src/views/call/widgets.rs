//! Pieces shared by the call views: the floating control card, its 44 px
//! buttons and the popover cards, after `features/call/styles.css.ts` of the
//! previous client.

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, BoxShadow, Div, ElementId, Hsla, IntoElement, Pixels, Point,
    SharedString, Stateful, Window, anchored, deferred, div, point, px,
};

use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, radius};

/// Which folds variant a soft button wears.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// `SurfaceVariant`: the quiet grey of a button that is on.
    Neutral,
    /// `Critical`: muted or off.
    Critical,
    /// `Primary`: camera or sharing on.
    Primary,
    /// `Success`: push-to-talk open.
    Success,
}

/// Background and text colour of a soft button of `tone`.
pub fn soft(theme: &Theme, tone: Tone) -> (Hsla, Hsla) {
    match tone {
        Tone::Neutral => (theme.surface_variant, theme.foreground),
        Tone::Critical => (theme.critical_container, theme.critical_on_container),
        Tone::Primary => (theme.primary_container, theme.primary_on_container),
        Tone::Success => (theme.success_container, theme.success_on_container),
    }
}

/// The fill a button takes under the pointer: a little of the text colour on top.
pub fn hovered(bg: Hsla, fg: Hsla) -> Hsla {
    bg.blend(fg.opacity(if fg.l > 0.5 { 0.08 } else { 0.06 }))
}

/// `--diddy-shadow-1..3` of the previous client.
pub fn shadow(theme: &Theme, level: u8) -> Vec<BoxShadow> {
    let (rim, a, b) = if theme.dark {
        (0.5, [0.28, 0.32, 0.5], [0.16, 0.0, 0.0])
    } else {
        (0.14, [0.06, 0.14, 0.24], [0.04, 0.0, 0.0])
    };
    let layer = |alpha: f32, y: f32, blur: f32, spread: f32| BoxShadow {
        color: gpui::black().opacity(alpha),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    match level {
        1 => vec![
            layer(rim * 0.4, 0., 0., 0.5),
            layer(a[0], 1., 2., 0.),
            layer(b[0], 2., 6., 0.),
        ],
        2 => vec![
            layer(rim * 0.8, 0., 0., 0.5),
            layer(if theme.dark { 0.28 } else { 0.10 }, 4., 12., 0.),
            layer(if theme.dark { 0.36 } else { 0.14 }, 12., 32., 0.),
        ],
        _ => vec![
            layer(rim, 0., 0., 0.5),
            layer(a[1], 10., 24., 0.),
            layer(a[2], 28., 72., 0.),
        ],
    }
}

/// The rounded bar the call controls sit on (`ControlCard`).
pub fn control_card(theme: &Theme) -> Div {
    h_flex()
        .flex_wrap()
        .justify_center()
        .gap(px(8.))
        .p(px(8.))
        .max_w_full()
        .min_w_0()
        .rounded(px(20.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.material)
        .shadow(shadow(theme, 3))
        .text_color(theme.foreground)
}

/// A hairline between two groups of the bar.
pub fn divider(theme: &Theme) -> Div {
    div().flex_none().w(px(1.)).h(px(24.)).bg(theme.border)
}

/// One 44 px soft icon button of the bar (`ControlButton`).
pub fn control_button(
    id: impl Into<ElementId>,
    glyph: Icon,
    filled: bool,
    tone: Tone,
    tip: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (bg, fg) = soft(theme, tone);
    let tip: SharedString = tip.into();
    div()
        .id(id)
        .size(px(44.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::ROW)
        .bg(bg)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |el| el.bg(hovered(bg, fg)))
        .active(move |el| el.bg(hovered(bg, fg).blend(fg.opacity(0.05))))
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .child(icon(glyph, px(24.)).filled(filled))
}

/// A button and its chevron as one rounded unit (`ControlSplit`).
pub fn split(
    id: impl Into<ElementId>,
    main: Stateful<Div>,
    chevron: Stateful<Div>,
    active: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_stretch()
        .rounded(radius::ROW)
        .bg(if active {
            theme.primary_container
        } else {
            theme.surface_variant
        })
        .child(main.rounded_r_none())
        .child(chevron)
}

/// The 24 px chevron of a split button, with the hairline on its left edge.
pub fn chevron(
    id: impl Into<ElementId>,
    tip: impl Into<SharedString>,
    open: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let fg = theme.foreground;
    let tip: SharedString = tip.into();
    div()
        .id(id)
        .w(px(24.))
        .h(px(44.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_r(radius::ROW)
        .border_l_1()
        .border_color(theme.border)
        .cursor_pointer()
        .when(open, |el| el.bg(fg.opacity(0.08)))
        .hover(move |el| el.bg(fg.opacity(0.08)))
        .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
        .text_color(fg)
        .child(icon(Icon::ChevronBottom, px(16.)))
}

/// A popover card anchored at `position`, closed by `on_dismiss` on a click
/// outside (`PopoverMenu`: strong material, card radius, shadow).
pub fn popover(
    id: impl Into<ElementId>,
    position: Point<Pixels>,
    corner: Anchor,
    width: Pixels,
    cx: &App,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    body: impl IntoElement,
) -> AnyElement {
    // A native player would draw over the popover.
    crate::watch_together::cover();
    let theme = cx.theme();
    deferred(
        anchored()
            .position(position)
            .anchor(corner)
            .snap_to_window_with_margin(px(8.))
            .child(
                v_flex()
                    .id(id)
                    .occlude()
                    .w(width)
                    .p(px(8.))
                    .rounded(radius::CARD)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover.opacity(0.94))
                    .text_color(theme.foreground)
                    .shadow(shadow(theme, 3))
                    .on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
                    .child(body),
            ),
    )
    .with_priority(2)
    .into_any_element()
}

/// A row of a popover menu: icon, label and an optional check.
pub fn menu_row(
    id: impl Into<ElementId>,
    glyph: Option<Icon>,
    label: impl Into<SharedString>,
    checked: bool,
    critical: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = theme.list_hover;
    let color = if critical {
        theme.danger
    } else {
        theme.foreground
    };
    h_flex()
        .id(id)
        .h(px(36.))
        .px(px(12.))
        .gap(px(8.))
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .text_color(color)
        .text_size(px(crate::theme::font_size::CALLOUT))
        .hover(move |el| el.bg(hover))
        .children(glyph.map(|glyph| icon(glyph, px(16.))))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .children(checked.then(|| icon(Icon::Check, px(16.))))
}
