use gpui::prelude::*;
use gpui::{FontWeight, SharedString, div, px};

use super::h_flex;
use crate::theme::{Theme, font_size};

/// The badge of something unread, in the room list and on threads. Mentions are
/// loud (primary colour), plain unread counts are quiet (soft grey): the
/// previous client's one rule for badges. Without a label it is a dot, for when
/// the number is not known.
pub fn unread_badge(label: Option<SharedString>, mention: bool, theme: &Theme) -> impl IntoElement {
    let (fill, text) = if mention {
        (theme.primary, theme.primary_foreground)
    } else {
        (theme.foreground.opacity(0.14), theme.foreground)
    };
    match label {
        Some(label) => h_flex()
            .h(px(16.))
            .min_w(px(16.))
            .px(px(4.))
            .flex_none()
            .justify_center()
            .rounded_full()
            .bg(fill)
            .text_color(text)
            .text_size(px(font_size::CAPTION2))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label),
        // A dot has no text to carry it, so the quiet one is a stronger grey.
        None => div()
            .size(px(8.))
            .flex_none()
            .rounded_full()
            .bg(if mention {
                fill
            } else {
                theme.foreground.opacity(0.45)
            }),
    }
}
