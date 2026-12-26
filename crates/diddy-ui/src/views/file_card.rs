//! The frame and the parts that file, audio, voice, video, poll and link cards
//! share, so that they look like one family.

use gpui::prelude::*;
use gpui::{Div, FontWeight, Hsla, SharedString, div, px};

use crate::components::v_flex;
use crate::theme::{Theme, font_size, fs, radius};

/// The card is 400 px wide, or less in a narrow timeline.
pub const CARD_WIDTH: f32 = 400.;
/// The space between the edge of a card and its content.
pub const CARD_PADDING: f32 = 12.;

/// The frame of a card: a fill that shows on the timeline, on a message under
/// the pointer and in a bubble alike.
pub fn shell(theme: &Theme) -> Div {
    // A phone draws its cards as filled shapes, without a line around them.
    let phone = theme.cell.is_some();
    v_flex()
        .max_w_full()
        .map(|el| {
            if phone {
                el.rounded(px(16.)).bg(theme.foreground.opacity(0.07))
            } else {
                el.rounded(radius::ROW)
                    .border_1()
                    .border_color(theme.foreground.opacity(0.08))
                    .bg(theme.foreground.opacity(0.05))
            }
        })
        .text_color(theme.foreground)
}

/// A file name on one line. It is shortened in the middle, so that the
/// extension stays readable.
pub fn name_line(name: &str) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_middle()
        .text_size(fs(14.))
        .line_height(fs(20.))
        .font_weight(FontWeight::MEDIUM)
        .child(SharedString::from(name.to_owned()))
}

/// The quiet line under a name: size, time, or what is happening.
pub fn detail(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(fs(font_size::CAPTION))
        .line_height(fs(17.))
        .text_color(color)
        .child(text.into())
}

/// The square that says what kind of file it is.
pub fn badge_tile(badge: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .size(fs(40.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(radius::SMALL)
        .bg(theme.primary_container)
        .text_color(theme.primary_on_container)
        .text_size(fs(font_size::CAPTION2))
        .font_weight(FontWeight::BOLD)
        .child(badge.into())
}
