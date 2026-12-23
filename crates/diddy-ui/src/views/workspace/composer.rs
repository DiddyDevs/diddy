//! The composer: the card with the message field, its buttons, the board that
//! opens above it and what stands under it.

use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, Focusable as _, MouseButton, MouseDownEvent, Window, div, point, px,
    relative,
};

use super::header::record_bounds;
use super::{Workspace, formatting, send_later};
use crate::components::{IconButton, Tooltip, focus, h_flex, icon, v_flex};
use crate::emoji::BoardTab;
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::timeline_model::COMPOSER_COLUMN_WIDTH;

/// The longest name the placeholder spells out, so that it stays one line.
const PLACEHOLDER_NAME: usize = 32;

/// What the empty message field says in the room called `name`.
pub(super) fn placeholder(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return diddy_i18n::t!("Send a message...").to_owned();
    }
    let name = if name.chars().count() > PLACEHOLDER_NAME {
        let start: String = name.chars().take(PLACEHOLDER_NAME - 1).collect();
        format!("{}…", start.trim_end())
    } else {
        name.to_owned()
    };
    diddy_i18n::t!("Message {{name}}", name = name)
}

impl Workspace {
    /// Names the selected room in the message field.
    pub(super) fn sync_placeholder(&mut self, cx: &mut Context<Self>) {
        let text = placeholder(
            self.state
                .read(cx)
                .selected_room()
                .map_or("", |room| room.title()),
        );
        self.composer
            .update(cx, |input, cx| input.set_placeholder(text, cx));
    }

    pub(super) fn render_composer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let has_text = !self.composer.read(cx).value().trim().is_empty()
            || self.attachments.read(cx).has_staged();
        let focused = self.composer.focus_handle(cx).contains_focused(window, cx);
        let recording = self.voice.read(cx).is_active();
        let board_tab = self.board.as_ref().map(|board| board.read(cx).tab());
        // The buttons stay beside the last line while the text grows upwards.
        // The field pads its 23 px line by 13 px above and below.
        let line = fs(23.).to_pixels(window.rem_size());
        let below = px(13.) + line / 2. - px(16.);
        let slot = |button: IconButton| div().flex_none().mb(below).child(button);
        let row = h_flex()
            .items_end()
            .px(px(7.))
            .gap(px(4.))
            .child(slot(
                IconButton::new(
                    "attach",
                    Icon::PlusCircle,
                    diddy_i18n::t!("Add attachment or poll"),
                )
                .active(self.add_menu.is_some())
                .on_click({
                    let this = cx.weak_entity();
                    move |event: &ClickEvent, _, cx| {
                        let above = event.position() - point(px(0.), px(20.));
                        this.update(cx, |this, cx| {
                            this.add_menu = match this.add_menu {
                                Some(_) => None,
                                None => Some(above),
                            };
                            cx.notify();
                        })
                        .ok();
                    }
                }),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(4.))
                    .child(self.composer.clone()),
            )
            .child(div().flex_none().mb(below).child(self.voice.clone()))
            // A recording takes the place of what writes text.
            .when(!recording, |row| {
                row.child(slot(
                    IconButton::new(
                        "format",
                        if self.toolbar_open {
                            Icon::AlphabetUnderline
                        } else {
                            Icon::Alphabet
                        },
                        diddy_i18n::t!("Formatting"),
                    )
                    .active(self.toolbar_open)
                    .on_click({
                        let this = cx.weak_entity();
                        move |_, _, cx| {
                            this.update(cx, |this, cx| {
                                this.toolbar_open = !this.toolbar_open;
                                cx.notify();
                            })
                            .ok();
                        }
                    }),
                ))
                .child(slot(self.board_button(
                    "sticker",
                    Icon::Sticker,
                    diddy_i18n::t!("Stickers"),
                    BoardTab::Sticker,
                    board_tab,
                    cx,
                )))
                .child(slot(self.board_button(
                    "emoji",
                    Icon::Smile,
                    diddy_i18n::t!("Emoji"),
                    BoardTab::Emoji,
                    board_tab,
                    cx,
                )))
                .child(
                    div()
                        .flex_none()
                        .mb(below)
                        .child(self.send_button(has_text, cx)),
                )
            });
        let bounds = self.composer_bounds.clone();
        let card = v_flex()
            .relative()
            .rounded(radius::CARD)
            .border_1()
            .border_color(if focused {
                theme.ring.opacity(0.7)
            } else {
                theme.foreground.opacity(0.10)
            })
            .bg(theme.background.opacity(0.94))
            .shadow(theme.shadow_1())
            .key_context(formatting::CONTEXT)
            .child(record_bounds(bounds.clone()))
            .child(self.attachments.clone())
            .children(self.render_mode_bar(cx))
            .child(row)
            .children(self.toolbar_open.then(|| self.render_format_toolbar(cx)))
            .children(self.board.clone().map(|board| {
                div()
                    .absolute()
                    .bottom(relative(1.))
                    .right(px(0.))
                    .mb(px(8.))
                    // A click elsewhere closes the board; its buttons in the
                    // composer do that themselves.
                    .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        if !bounds
                            .get()
                            .is_some_and(|card| card.contains(&event.position))
                        {
                            this.board = None;
                            cx.notify();
                        }
                    }))
                    .child(board)
            }));
        let card = self.format_actions(card, cx);
        v_flex()
            .flex_none()
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .max_w(px(COMPOSER_COLUMN_WIDTH))
                    .mx_auto()
                    .px(px(16.))
                    .children(self.render_autocomplete(cx))
                    .child(self.send_later.bar.clone())
                    .child(card)
                    .children(self.notice.clone().map(|notice| {
                        div()
                            .id("composer-notice")
                            .mt(px(4.))
                            .px(px(12.))
                            .text_size(fs(font_size::CAPTION))
                            .text_color(if self.slash.is_success(&notice) {
                                theme.muted_foreground
                            } else {
                                theme.danger
                            })
                            .cursor_pointer()
                            .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Dismiss"), cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            }))
                            .child(notice)
                    })),
            )
            .child(self.render_seen_by(cx))
    }

    fn board_button(
        &self,
        id: &'static str,
        glyph: Icon,
        label: &'static str,
        tab: BoardTab,
        open: Option<BoardTab>,
        cx: &mut Context<Self>,
    ) -> IconButton {
        let this = cx.weak_entity();
        IconButton::new(id, glyph, label)
            .active(open == Some(tab))
            .on_click(move |_, window, cx| {
                this.update(cx, |this, cx| this.toggle_board(tab, window, cx))
                    .ok();
            })
    }

    /// Filled with the accent only while there is something to send. A right
    /// click offers to send later.
    fn send_button(&self, ready: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let button = div()
            .id("send")
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SMALL)
            .map(|el| {
                if ready {
                    el.bg(theme.primary)
                        .text_color(theme.primary_foreground)
                        .hover(|el| el.bg(theme.primary_hover))
                        .active(|el| el.bg(theme.primary_active))
                } else {
                    el.text_color(theme.foreground.opacity(0.4))
                        .hover(|el| el.bg(theme.ghost_hover))
                }
            })
            .tooltip(|_, cx| Tooltip::text(diddy_i18n::text(send_later::SEND_TOOLTIP), cx))
            .child(icon(Icon::Send, px(20.)));
        focus::control(button, &theme)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.open_send_menu(event.position, cx)
                }),
            )
            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_placeholder_names_the_room() {
        assert_eq!(placeholder("studio-chat"), "Message studio-chat");
        assert_eq!(placeholder(" Mia Chen "), "Message Mia Chen");
        assert_eq!(placeholder("  "), "Send a message...");
        assert_eq!(
            placeholder("very-long-room-name-for-quarterly-planning-and-budget"),
            "Message very-long-room-name-for-quarter…"
        );
    }
}
