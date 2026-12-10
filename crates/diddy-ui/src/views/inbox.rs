//! The Inbox's pages: Notifications, Invites and Saved. For now each is a
//! header and a line; their own issues fill them in (#172, #173, #174).

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, div, px};

use super::sidebar::HEADER_HEIGHT;
use crate::components::{icon, v_flex};
use crate::icons::Icon;
use crate::rail;
use crate::state::Page;
use crate::theme::{ActiveTheme as _, font_size};

/// The page of an Inbox row, with its icon and title centred in the header
/// like the previous client's `PageHeader balance`.
pub(crate) fn placeholder_page(page: &Page, cx: &App) -> Option<AnyElement> {
    let title = rail::inbox_page_title(page)?;
    let (glyph, line) = match page {
        Page::Invites => (
            Icon::Mail,
            "Accept or decline your invites in the list next to this page.",
        ),
        Page::Saved => (Icon::Bookmark, "Saved messages will be listed here."),
        _ => (
            Icon::MessageUnread,
            "Your recent notifications will be listed here.",
        ),
    };
    let theme = cx.theme();
    Some(
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                gpui::div()
                    .h(px(HEADER_HEIGHT))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .px(px(16.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(icon(glyph, px(24.)))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(font_size::CALLOUT))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .text_size(px(font_size::BODY))
                    .text_color(theme.muted_foreground)
                    .child(line),
            )
            .into_any_element(),
    )
}
