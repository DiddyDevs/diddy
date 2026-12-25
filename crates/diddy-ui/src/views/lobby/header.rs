//! The lobby's header, as the room header: the space's picture, name and
//! topic, then its actions. A click on the topic shows all of it.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, MouseButton, Stateful, canvas, div, px};

use super::LobbyView;
use crate::components::{Avatar, Button, Modal, Tooltip, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::views::phone;
use crate::views::sidebar::HEADER_HEIGHT;
use diddy_i18n::t;

/// A button of the header, filled while what it opens is open.
fn header_button(
    id: &'static str,
    glyph: Icon,
    tip: &'static str,
    active: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let (hover, pressed) = (theme.list_hover, theme.list_active);
    let button = div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .size(px(32.))
        .items_center()
        .justify_center()
        .rounded(radius::SMALL)
        .cursor_pointer()
        .when(active, |el| el.bg(pressed))
        .when(!active, |el| el.hover(move |el| el.bg(hover)))
        .active(move |el| el.bg(pressed))
        .tooltip(move |_, cx| Tooltip::text(tip, cx))
        .child(icon(glyph, px(20.)).filled(active));
    focus::control(button, theme)
}

impl LobbyView {
    /// The space's name, topic and avatar, as far as they are known.
    fn space_text(&self, cx: &gpui::App) -> (String, Option<String>, Option<String>) {
        self.state
            .read(cx)
            .spaces
            .iter()
            .find(|space| space.id == self.space_id)
            .map_or_else(
                || (t!("Space").to_owned(), None, None),
                |space| {
                    (
                        space.name.clone(),
                        space.topic.clone(),
                        space.avatar_url.clone(),
                    )
                },
            )
    }

    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let members_open = self.state.read(cx).show_members;
        let (name, topic, avatar_url) = self.space_text(cx);
        let menu_open = self.sidebar.read(cx).lobby_menu_open();
        let bounds = self.menu_button.clone();
        let recorded = bounds.clone();
        let bar = match phone::back_button(cx) {
            Some(back) => phone::bar(theme.window, &theme).child(back),
            None => h_flex()
                .h(px(HEADER_HEIGHT))
                .flex_none()
                .pl(px(16.))
                .pr(px(8.))
                .border_b_1()
                .border_color(theme.border),
        };
        bar.gap(px(12.))
            .child(
                Avatar::new(name.clone())
                    .seed(self.space_id.clone())
                    .image(avatar_url)
                    .tinted()
                    .letters(2)
                    .radius(radius::ROW)
                    .size(px(36.)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::CALLOUT))
                            .line_height(fs(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .children(topic.map(|topic| {
                        div()
                            .id("lobby-header-topic")
                            .truncate()
                            .cursor_pointer()
                            .text_size(fs(font_size::CAPTION))
                            .line_height(fs(16.))
                            .text_color(theme.muted_foreground)
                            .hover(|el| el.text_color(theme.foreground))
                            .child(topic.lines().next().unwrap_or_default().to_owned())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.topic_open = true;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(4.))
                    .child(
                        header_button(
                            "lobby-members",
                            Icon::User,
                            t!("Members"),
                            members_open,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.set_show_members(!state.show_members, cx)
                            });
                        })),
                    )
                    .child(
                        header_button(
                            "lobby-menu",
                            Icon::VerticalDots,
                            t!("More Options"),
                            menu_open,
                            &theme,
                        )
                        .child(
                            canvas(move |area, _, _| recorded.set(area), |_, _, _, _| {})
                                .absolute()
                                .size_full(),
                        )
                        // A press outside closes the open menu before the button
                        // hears of it, so the button remembers whether it was open.
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, _| this.menu_was_open = menu_open),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let close = std::mem::take(&mut this.menu_was_open);
                            let space_id = this.space_id.clone();
                            let button = bounds.get();
                            this.sidebar.update(cx, |sidebar, cx| {
                                if close {
                                    sidebar.close_menu(cx);
                                } else {
                                    sidebar.open_lobby_menu(space_id, button, cx);
                                }
                            });
                        })),
                    )
                    // On a phone the arrow at the start does it.
                    .children(theme.cell.is_none().then(|| {
                        header_button("lobby-close", Icon::Cross, t!("Close"), false, &theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |state, cx| state.close_page(cx))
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
        let (name, topic, _) = self.space_text(cx);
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
                        .text_size(fs(font_size::BODY))
                        .text_color(theme.foreground)
                        .child(topic?),
                )
                .footer(
                    Button::new("lobby-topic-close", t!("Close"))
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
