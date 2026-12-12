//! What floats over the message list: the typing pill at the bottom edge and
//! the "Jump to ..." chips (`RoomViewTyping.tsx`, `RoomTimeline.tsx`,
//! `RoomTimeline.css.ts` of the previous client).

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, FontWeight, SharedString, Window,
    div, px,
};

use crate::components::{Tooltip, h_flex, icon};
use crate::icons::Icon;
use crate::theme::Theme;
use crate::timeline_model::{
    TYPING_DOTS_CYCLE, TYPING_DOTS_FPS, TYPING_PILL_HEIGHT, TYPING_PILL_RISE, TypingPart, css_ease,
    typing_dot_opacity, typing_pill_rise,
};

/// The previous client's `--diddy-shadow-2` of the floating capsules.
fn capsule_shadow() -> Vec<gpui::BoxShadow> {
    let layer = |y: f32, blur: f32, alpha: f32| gpui::BoxShadow {
        color: gpui::hsla(0., 0., 0., alpha),
        offset: gpui::point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    };
    vec![layer(1., 2., 0.12), layer(6., 18., 0.18)]
}

/// Three 4 px dots that pulse one after another, at [`TYPING_DOTS_FPS`]
/// rather than at the display's rate.
fn typing_dots(theme: &Theme) -> AnyElement {
    h_flex()
        .gap(px(2.))
        .children((0..3).map(|index| {
            div()
                .size(px(4.))
                .rounded_full()
                .bg(theme.foreground.opacity(0.7))
                .with_animation(
                    ("typing-dot", index),
                    Animation::new(TYPING_DOTS_CYCLE)
                        .repeat()
                        .with_max_fps(TYPING_DOTS_FPS),
                    move |dot, phase| dot.opacity(typing_dot_opacity(phase, index)),
                )
        }))
        .into_any_element()
}

/// "**Ava** and **Leo** are typing..." in a 24 px capsule with animated dots
/// and a small × that hides it. It slides up into place when it appears. The
/// caller anchors it at the bottom edge of the list so that it takes no room.
pub fn typing_pill(
    parts: Vec<TypingPart>,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let hover = theme.foreground.opacity(0.10);
    let text = h_flex()
        .min_w_0()
        .overflow_hidden()
        .children(parts.into_iter().map(|part| {
            match part {
                TypingPart::Name(name) => div()
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(name))
                    .into_any_element(),
                TypingPart::Glue(glue) => div()
                    .text_color(theme.foreground.opacity(0.7))
                    .child(SharedString::from(glue))
                    .into_any_element(),
            }
        }));
    h_flex()
        .h(px(TYPING_PILL_HEIGHT))
        .min_w_0()
        .max_w_full()
        .pl(px(12.))
        .pr(px(4.))
        .gap(px(8.))
        .rounded_full()
        .bg(theme.menu)
        .border_1()
        .border_color(theme.border)
        .text_color(theme.foreground)
        .text_size(px(12.))
        .child(typing_dots(theme))
        .child(text)
        .child(
            div()
                .id("typing-dismiss")
                .flex_none()
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(|_, cx| Tooltip::text("Drop Typing Status", cx))
                .on_click(move |_, window, cx| on_dismiss(window, cx))
                .child(icon(Icon::Cross, px(12.))),
        )
        .relative()
        // Runs again each time the pill comes back, because a hidden pill
        // drops its animation state; skipped when the system reduces motion.
        .with_animation(
            "typing-pill-rise",
            Animation::new(TYPING_PILL_RISE).with_easing(css_ease),
            |pill, progress| {
                let (opacity, below) = typing_pill_rise(progress);
                pill.opacity(opacity).top(px(below))
            },
        )
        .into_any_element()
}

/// A floating capsule button: icon and label. `primary` is the accent
/// variant ("Jump to Unread"), the other one the surface-variant fill.
pub fn float_chip(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let (fill, border, text) = if primary {
        (
            theme.primary_container,
            theme.primary.opacity(0.45),
            theme.primary_on_container,
        )
    } else {
        (theme.menu, theme.border, theme.foreground)
    };
    h_flex()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .gap(px(4.))
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(border)
        .text_color(text)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .shadow(capsule_shadow())
        .cursor_pointer()
        .on_click(on_click)
        .child(icon(glyph, px(12.)))
        .child(label)
        .into_any_element()
}
