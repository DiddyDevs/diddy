//! The top of the lobby, like the previous client's `NativeLobbyHero`: the
//! space's large avatar, its name and its topic, centred.

use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, div, px};

use super::LobbyView;
use crate::components::{Avatar, Button, Modal, v_flex};
use crate::theme::{ActiveTheme as _, font_size, radius};

/// The previous client's hero column.
const HERO_WIDTH: f32 = 466.;
const AVATAR_SIZE: f32 = 72.;

impl LobbyView {
    /// The space's name and topic, as far as they are known.
    fn hero_text(&self, cx: &gpui::App) -> (String, Option<String>, Option<String>) {
        self.state
            .read(cx)
            .spaces
            .iter()
            .find(|space| space.id == self.space_id)
            .map_or_else(
                || ("Space".to_owned(), None, None),
                |space| {
                    (
                        space.name.clone(),
                        space.topic.clone(),
                        space.avatar_url.clone(),
                    )
                },
            )
    }

    pub(super) fn render_hero(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (name, topic, avatar_url) = self.hero_text(cx);
        v_flex()
            .w_full()
            .max_w(px(HERO_WIDTH))
            .mx_auto()
            .py(px(40.))
            .gap(px(16.))
            .items_center()
            .child(
                Avatar::new(name.clone())
                    .seed(self.space_id.clone())
                    .image(avatar_url)
                    .tinted()
                    .letters(2)
                    .radius(radius::CARD)
                    .size(px(AVATAR_SIZE)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_size(px(font_size::TITLE2))
                            .line_height(px(28.))
                            .font_weight(FontWeight::BOLD)
                            .child(name),
                    )
                    .children(topic.map(|topic| {
                        // Three lines; a click shows all of it.
                        div()
                            .id("lobby-hero-topic")
                            .w_full()
                            .text_center()
                            .text_size(px(font_size::CALLOUT))
                            .line_height(px(22.))
                            .text_color(theme.muted_foreground)
                            .line_clamp(3)
                            .cursor_pointer()
                            .hover(|el| el.underline())
                            .child(topic)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.topic_open = true;
                                cx.notify();
                            }))
                    })),
            )
            .into_any_element()
    }

    /// The whole topic, which scrolls when long.
    pub(super) fn render_topic(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.topic_open {
            return None;
        }
        let theme = cx.theme().clone();
        let (name, topic, _) = self.hero_text(cx);
        Some(
            Modal::new("lobby-topic", name)
                .on_close(cx.listener(|this, _, _, cx| {
                    this.topic_open = false;
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .id("lobby-topic-text")
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .text_size(px(font_size::BODY))
                        .text_color(theme.foreground)
                        .child(topic?),
                )
                .footer(
                    Button::new("lobby-topic-close", "Close")
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.topic_open = false;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}
