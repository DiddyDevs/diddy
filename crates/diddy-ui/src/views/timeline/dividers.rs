use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, Hsla, SharedString, div, px};

use crate::components::h_flex;
use crate::theme::{Theme, font_size, fs};
use diddy_i18n::t;

/// The small text of both dividers.
fn label_text(label: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex_none()
        .text_size(fs(font_size::CAPTION2))
        .line_height(fs(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}

/// A line across the messages with something in the middle.
fn across(middle: gpui::Div, line: Hsla) -> AnyElement {
    let line = || div().flex_1().h(px(1.)).bg(line);
    h_flex()
        .w_full()
        .gap(px(12.))
        .px(px(20.))
        .pt(px(16.))
        .pb(px(4.))
        .child(line())
        .child(middle)
        .child(line())
        .into_any_element()
}

/// The day the messages below are from: quiet text on a hairline.
pub fn day_divider(label: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    if theme.cell.is_some() {
        // Only the day, in the middle, on a phone.
        return h_flex()
            .w_full()
            .justify_center()
            .pt(px(14.))
            .pb(px(2.))
            .child(label_text(label).text_color(crate::phone_theme::faint(theme)))
            .into_any_element();
    }
    let label = label_text(label).text_color(theme.foreground.opacity(0.65));
    across(label, theme.border)
}

/// The same between bubbles: on a pill in the middle.
pub fn day_pill(label: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    let label = label_text(label)
        .px(px(10.))
        .py(px(4.))
        .rounded_full()
        .bg(theme.background.blend(theme.foreground.opacity(0.08)))
        .text_color(theme.foreground.opacity(0.7));
    h_flex()
        .w_full()
        .justify_center()
        .pt(px(16.))
        .pb(px(4.))
        .child(label)
        .into_any_element()
}

/// The marker above the first unread message, in the accent colour.
pub fn new_messages_divider(theme: &Theme) -> AnyElement {
    if theme.cell.is_some() {
        // A thin line that ends in the word.
        return h_flex()
            .w_full()
            .gap(px(8.))
            .px(px(16.))
            .pt(px(10.))
            .pb(px(2.))
            .child(div().flex_1().h(px(1.)).bg(theme.primary.opacity(0.45)))
            .child(
                label_text(t!("New").to_uppercase())
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.primary),
            )
            .into_any_element();
    }
    across(
        label_text(t!("New Messages"))
            .px(px(10.))
            .py(px(3.))
            .rounded_full()
            .bg(theme.primary)
            .text_color(theme.primary_foreground),
        theme.primary.opacity(0.7),
    )
}
