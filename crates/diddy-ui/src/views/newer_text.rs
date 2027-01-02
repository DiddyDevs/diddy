//! What an editor says when its message was changed elsewhere since, by another device or in another
//! place of this one: saving would overwrite that text.

use gpui::prelude::*;
use gpui::{AnyElement, App, ClickEvent, Window, div, px};

use crate::components::{Button, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Of a longer text the rest is reached by scrolling.
const TEXT_HEIGHT: f32 = 90.;

/// The new `text` of the message. `take` puts it into the editor.
pub fn newer_text(
    text: String,
    take: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .p(px(8.))
        .gap(px(6.))
        .rounded(radius::CONTROL)
        .bg(theme.warning_container)
        .border_1()
        .border_color(theme.warning_line)
        .text_color(theme.warning_on_container)
        .child(
            h_flex()
                .gap(px(6.))
                .items_start()
                .text_size(fs(font_size::CAPTION))
                .child(div().flex_none().pt(px(2.)).child(icon(Icon::Warning, px(14.))))
                .child(div().flex_1().min_w_0().child(diddy_i18n::t!(
                    "This message has changed since you began to edit it. If you save your changes, they replace the new text:"
                ))),
        )
        .child(
            div()
                .id("newer-text")
                .max_h(fs(TEXT_HEIGHT))
                .overflow_y_scroll()
                .text_size(fs(font_size::BODY))
                .child(text),
        )
        .child(
            h_flex().child(
                Button::new("newer-text-take", diddy_i18n::t!("Use new text")).on_click(take),
            ),
        )
        .into_any_element()
}
