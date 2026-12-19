//! The rows between messages: the day divider and the "New Messages" marker,
//! drawn like the previous client's `DayPill` and `NewPill`
//! (`features/room/RoomTimeline.css.ts`).

use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, SharedString, div, px};

use crate::components::h_flex;
use crate::theme::Theme;

/// The small capsule text of both dividers: 11 px, 14 px line, semibold.
fn pill_text(label: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}

/// A centred capsule on the surface-variant fill with a hairline, quiet text.
/// There are no lines beside it.
pub fn day_divider(label: String, theme: &Theme) -> AnyElement {
    h_flex()
        .w_full()
        .justify_center()
        .px(px(8.))
        .pt(px(12.))
        .pb(px(4.))
        .child(
            div()
                .px(px(10.))
                .py(px(3.))
                .rounded_full()
                .border_1()
                .border_color(theme.foreground.opacity(0.08))
                .bg(theme.surface_variant)
                .text_color(theme.foreground.opacity(0.72))
                .child(pill_text(label)),
        )
        .into_any_element()
}

/// The marker above the first unread message: lines of the accent colour at
/// 60 % around a solid "New Messages" pill.
pub fn new_messages_divider(theme: &Theme) -> AnyElement {
    let line = || div().flex_1().h(px(1.)).bg(theme.primary.opacity(0.6));
    h_flex()
        .w_full()
        .items_center()
        .gap(px(8.))
        .px(px(20.))
        .pt(px(12.))
        .pb(px(4.))
        .child(line())
        .child(
            div()
                .px(px(10.))
                .py(px(3.))
                .rounded_full()
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .child(pill_text("New Messages")),
        )
        .child(line())
        .into_any_element()
}
