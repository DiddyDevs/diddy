//! The bar above a composer with the messages written there that could not be
//! sent and did not fit back into it, because something else was being written.

use gpui::prelude::*;
use gpui::{AnyElement, App, Window, div, px};

use crate::components::{IconButton, IconButtonSize, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::unsent_model::{self, Place, Unsent};

/// `None` if no message of `place` waits. `put_back` gets the one to put back
/// into the composer, or to send again if it is a voice message.
pub fn unsent_bar(
    place: &Place,
    put_back: impl Fn(Unsent, &mut Window, &mut App) + Clone + 'static,
    cx: &mut App,
) -> Option<AnyElement> {
    let store = unsent_model::store(cx);
    let waiting: Vec<_> = store
        .read(cx)
        .at(place)
        .map(|(id, message)| {
            let voice = message.voice.is_some();
            (id, voice, message.summary(), message.error_text())
        })
        .collect();
    if waiting.is_empty() {
        return None;
    }
    let theme = cx.theme().clone();
    let take = move |id: u64, cx: &mut App| {
        store.update(cx, |store, cx| {
            cx.notify();
            store.take(id)
        })
    };
    let rows = waiting.into_iter().map(|(id, voice, summary, error)| {
        let button = |name: &'static str, glyph, tip| {
            IconButton::new((name, id as usize), glyph, tip).size(IconButtonSize::Small)
        };
        let (back, glyph, tip) = if voice {
            ("unsent-retry", Icon::Reload, diddy_i18n::t!("Try again"))
        } else {
            (
                "unsent-edit",
                Icon::Pencil,
                diddy_i18n::t!("Edit: back into the composer"),
            )
        };
        h_flex()
            .gap(px(8.))
            .px(px(12.))
            .py(px(4.))
            .child(icon(Icon::Warning, px(16.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::BODY))
                            .child(summary),
                    )
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.danger)
                            .child(error),
                    ),
            )
            .child(button(back, glyph, tip).on_click({
                let (take, put_back) = (take.clone(), put_back.clone());
                move |_, window, cx| {
                    if let Some(message) = take(id, cx) {
                        put_back(message, window, cx);
                    }
                }
            }))
            .child(
                button("unsent-discard", Icon::Delete, diddy_i18n::t!("Discard")).on_click({
                    let take = take.clone();
                    move |_, _, cx| {
                        take(id, cx);
                    }
                }),
            )
    });
    Some(
        v_flex()
            .mx(px(8.))
            .mb(px(4.))
            .rounded(radius::ROW)
            .bg(theme.background.opacity(0.94))
            .border_1()
            .border_color(theme.surface_variant_line)
            .children(rows)
            .into_any_element(),
    )
}
