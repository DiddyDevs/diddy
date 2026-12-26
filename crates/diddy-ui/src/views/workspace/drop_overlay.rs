use gpui::prelude::*;
use gpui::{AnyElement, ExternalPaths, FontWeight, div, px};

use crate::components::{icon, v_flex};
use crate::icons::Icon;
use crate::theme::{Theme, font_size, fs, radius};

/// "Drop Files in “studio-chat”"; "Room" stands in for a room without a name.
pub(super) fn title(room_name: &str) -> String {
    let name = room_name.trim();
    diddy_i18n::t!(
        "Drop Files in “{{room}}”",
        room = if name.is_empty() {
            diddy_i18n::t!("Room")
        } else {
            name
        }
    )
}

const HINT: &str = diddy_i18n::t_mark!("They wait above the message field until you send them.");

/// Hidden until files are dragged over the row it covers, and out of the way of
/// the drop itself. It has to ask for itself and not for a group: GPUI looks at
/// `group_drag_over` only on elements that listen to the mouse in another way too.
pub(super) fn drop_overlay(room_name: &str, theme: &Theme) -> AnyElement {
    let card = v_flex()
        .items_center()
        .max_w(px(420.))
        .gap(px(6.))
        .px(px(32.))
        .py(px(28.))
        .rounded(radius::CARD)
        .border_1()
        .border_color(theme.rim)
        .bg(theme.menu)
        .text_color(theme.foreground)
        .shadow(theme.shadow_3())
        .child(
            div()
                .size(px(56.))
                .mb(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::CARD)
                .bg(theme.primary.opacity(0.14))
                .child(icon(Icon::File, px(28.)).color(theme.primary)),
        )
        .child(
            div()
                .text_center()
                .text_size(fs(font_size::HEADLINE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title(room_name)),
        )
        .child(
            div()
                .text_center()
                .text_size(fs(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::text(HINT)),
        );
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .p(px(8.))
        .invisible()
        .drag_over::<ExternalPaths>(|style, _, _, _| style.visible())
        .bg(gpui::black().opacity(if theme.dark { 0.55 } else { 0.35 }))
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::PANEL)
                .border_2()
                .border_dashed()
                .border_color(theme.primary)
                .child(card),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_names_the_room() {
        assert_eq!(title("studio-chat"), "Drop Files in “studio-chat”");
        assert_eq!(title("  "), "Drop Files in “Room”");
    }
}
