use gpui::prelude::*;
use gpui::{Div, FontWeight, Hsla, SharedString, div, px};

use super::h_flex;
use crate::theme::{Theme, font_size, fs};

/// The fill and text of a badge: the accent for a mention, a grey that can be
/// read on any surface for the rest.
fn colors(mention: bool, surface: Hsla, theme: &Theme) -> (Hsla, Hsla) {
    if mention {
        (theme.primary, theme.primary_foreground)
    } else {
        let grey = if theme.dark { 0.24 } else { 0.16 };
        (
            surface.blend(theme.foreground.opacity(grey)),
            theme.foreground,
        )
    }
}

fn pill(label: SharedString, (fill, text): (Hsla, Hsla)) -> Div {
    h_flex()
        .h(fs(18.))
        .min_w(fs(18.))
        .px(px(5.))
        .flex_none()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .text_color(text)
        .text_size(fs(font_size::CAPTION2))
        .line_height(fs(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

/// How much is unread, or a dot where there is no room for a number.
pub fn unread_badge(
    label: Option<SharedString>,
    mention: bool,
    theme: &Theme,
) -> impl IntoElement + use<> {
    match label {
        Some(label) => pill(label, colors(mention, theme.sidebar, theme)),
        // A dot has no text to carry it, so the quiet one is a stronger grey.
        None => div()
            .size(px(8.))
            .flex_none()
            .rounded_full()
            .bg(if mention {
                theme.primary
            } else {
                theme.foreground.opacity(0.45)
            }),
    }
}

/// An unread badge that lies on a picture, with a ring in the colour of the
/// surface around it.
pub fn ringed_badge(
    label: SharedString,
    mention: bool,
    surface: Hsla,
    theme: &Theme,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_none()
        .p(px(2.5))
        .rounded_full()
        .bg(surface)
        .child(pill(label, colors(mention, surface, theme)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_is_the_accent_and_the_rest_is_a_solid_grey() {
        for theme in [Theme::dark(None), Theme::light(None)] {
            assert_eq!(colors(true, theme.sidebar, &theme).0, theme.primary);
            let (fill, text) = colors(false, theme.sidebar, &theme);
            // Nothing of a picture under it shines through.
            assert_eq!(fill.a, 1.);
            assert!((fill.l - theme.sidebar.l).abs() > 0.08);
            assert!((fill.l - text.l).abs() > 0.4);
        }
    }
}
