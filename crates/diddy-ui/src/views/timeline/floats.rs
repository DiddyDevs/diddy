use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, FontWeight, SharedString, Window,
    div, px,
};

use crate::components::press::rounded_press_mark;
use crate::components::{Tooltip, focus, h_flex, icon, motion};
use crate::icons::Icon;
use crate::theme::{Theme, font_size, fs};
use crate::timeline_model::{
    TYPING_DOTS_CYCLE, TYPING_DOTS_FPS, TYPING_PILL_HEIGHT, TYPING_PILL_RISE, TypingPart, css_ease,
    typing_dot_opacity, typing_pill_rise,
};
use diddy_i18n::t;

/// Three 4 px dots that pulse one after another, at [`TYPING_DOTS_FPS`]
/// rather than at the display's rate, and not while the window is inactive.
fn typing_dots(theme: &Theme) -> AnyElement {
    h_flex()
        .gap(px(2.))
        .children((0..3).map(|index| {
            motion::repeating(
                div()
                    .size(px(4.))
                    .rounded_full()
                    .bg(theme.foreground.opacity(0.7)),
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
        .h(fs(TYPING_PILL_HEIGHT))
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
        .text_size(fs(12.))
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
                .tooltip(|_, cx| Tooltip::text(t!("Drop Typing Status"), cx))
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
/// variant (something new waits there), the other one the colour of menus.
pub fn float_chip(
    id: &'static str,
    glyph: Icon,
    label: impl Into<SharedString>,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let (fill, hover, border, text) = if primary {
        (
            theme.primary,
            theme.primary_hover,
            theme.primary,
            theme.primary_foreground,
        )
    } else {
        // An opaque fill, since messages scroll under it.
        (
            theme.menu,
            theme.menu.blend(theme.ghost_active),
            theme.rim,
            theme.foreground,
        )
    };
    let chip = h_flex()
        .id(id)
        .h(fs(32.))
        .px(px(12.))
        .gap(px(6.))
        .rounded_full()
        .bg(fill)
        .border_1()
        .border_color(border)
        .text_color(text)
        .text_size(fs(font_size::BODY))
        .font_weight(FontWeight::MEDIUM)
        .shadow(theme.shadow_1());
    let chip = focus::control(chip, theme)
        .cursor_pointer()
        .occlude()
        .hover(move |chip| chip.bg(hover))
        .on_click(on_click)
        .child(icon(glyph, px(14.)))
        .child(label.into());
    motion::appear(h_flex().child(chip), id, motion::CALM, motion::From::Below).into_any_element()
}

/// Back to the newest message of a phone: a round button, with how many came since.
pub fn latest_button(
    new: usize,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    const SIDE: f32 = 40.;
    let button = div()
        .id("jump-to-latest")
        .relative()
        .size(px(SIDE))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme.menu)
        .border_1()
        .border_color(theme.rim)
        .shadow(theme.shadow_1())
        .occlude()
        .on_click(on_click)
        .child(icon(Icon::ChevronBottom, px(20.)))
        .child(rounded_press_mark(px(SIDE / 2.), theme.ghost_active))
        .children((new > 0).then(|| {
            h_flex()
                .absolute()
                .top(px(-6.))
                .right(px(-4.))
                .h(px(18.))
                .min_w(px(18.))
                .px(px(5.))
                .justify_center()
                .rounded_full()
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .child(if new > 99 {
                    "99+".to_owned()
                } else {
                    new.to_string()
                })
        }));
    motion::appear(
        h_flex().child(button),
        "jump-to-latest",
        motion::CALM,
        motion::From::Below,
    )
    .into_any_element()
}
