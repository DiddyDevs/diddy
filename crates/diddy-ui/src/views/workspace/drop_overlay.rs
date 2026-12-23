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

const HINT: &str = diddy_i18n::t_mark!("Drag and drop files here or click for selection dialog");

/// Hidden until files are dragged over the row it sits in (the `room-drop`
/// group), and out of the way of the drop itself.
pub(super) fn drop_overlay(room_name: &str, theme: &Theme) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .invisible()
        .group_drag_over::<ExternalPaths>("room-drop", |style| style.visible())
        .bg(gpui::black().opacity(if theme.dark { 0.55 } else { 0.35 }))
        .child(
            v_flex()
                .items_center()
                .gap(px(24.))
                .p(px(60.))
                .rounded(radius::PANEL)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.foreground)
                .shadow_lg()
                .child(icon(Icon::File, px(48.)))
                .child(
                    div()
                        .text_size(fs(font_size::HEADLINE + 3.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title(room_name)),
                )
                .child(
                    div()
                        .text_size(fs(font_size::BODY))
                        .child(diddy_i18n::text(HINT)),
                ),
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
