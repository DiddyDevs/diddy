//! The composer: the card with the message field, its buttons, the board that
//! opens above it and what stands under it.

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Div, Focusable as _, MouseButton, MouseDownEvent, NativeView,
    Window, div, point, px, relative,
};

use super::autocomplete::Completes as _;
use super::header::record_bounds;
use super::{Workspace, formatting, send_later};
use crate::components::press::rounded_press_mark;
use crate::components::sheet::PopoverSheet;
use crate::components::{IconButton, Tooltip, focus, h_flex, icon, v_flex};
use crate::emoji::BoardTab;
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::timeline_model::{COMPOSER_COLUMN_WIDTH, PHONE_EDGE, columns};
use crate::unsent_model::Place;
use crate::views::phone;
use crate::views::unsent_bar::unsent_bar;

/// Beside the field of a phone.
const PHONE_MARGIN: f32 = 10.;

/// The longest name the placeholder spells out, so that it stays one line.
const PLACEHOLDER_NAME: usize = 32;
/// The same on a phone, between the buttons of the field.
const PLACEHOLDER_NAME_ON_PHONE: usize = 17;

/// How much of a name the placeholder has room for at a text size of `scale` percent.
fn placeholder_room(phone: bool, scale: u16) -> usize {
    if phone {
        (PLACEHOLDER_NAME_ON_PHONE * 100 / usize::from(scale.max(100))).max(8)
    } else {
        PLACEHOLDER_NAME
    }
}

/// What the empty message field says in the room called `name`.
pub(super) fn placeholder(name: &str, most: usize) -> String {
    let name = name.trim();
    if name.is_empty() {
        return diddy_i18n::t!("Send a message...").to_owned();
    }
    let name = if name.chars().count() > most {
        let start: String = name.chars().take(most - 1).collect();
        format!("{}…", start.trim_end())
    } else {
        name.to_owned()
    };
    diddy_i18n::t!("Message {{name}}", name = name)
}

/// The glass under the parts of the composer, where the system has some.
pub(super) struct ComposerGlass {
    pub field: NativeView,
    /// Under "Replying to".
    pub mode: NativeView,
}

/// A bar in the width of the composer, on `glass`.
pub(super) fn on_glass(glass: NativeView, bar: AnyElement) -> AnyElement {
    div()
        .relative()
        .mx(px(PHONE_MARGIN))
        .mb(px(6.))
        .occlude()
        .child(div().absolute().inset_0().child(glass))
        .child(div().relative().child(bar))
        .into_any_element()
}

impl Workspace {
    /// Names the selected room in the message field.
    pub(super) fn sync_placeholder(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let most = placeholder_room(state.phone, crate::settings::get(cx).font_scale);
        let text = placeholder(state.selected_room().map_or("", |room| room.title()), most);
        self.composer
            .update(cx, |input, cx| input.set_placeholder(text, cx));
    }

    pub(super) fn render_composer(
        &self,
        glass: Option<ComposerGlass>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let has_text = !self.composer.read(cx).value().trim().is_empty()
            || self.attachments.read(cx).has_staged();
        let focused = self.composer.focus_handle(cx).contains_focused(window, cx);
        let phone = self.state.read(cx).phone;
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
        let row = if phone {
            let field = glass.as_ref().map(|glass| glass.field.clone());
            self.phone_composer_row(field, has_text, recording, cx)
        } else {
            row
        };
        let bounds = self.composer_bounds.clone();
        let card = v_flex()
            .relative()
            .when(!phone, |card| {
                card.border_1()
                    .border_color(if focused {
                        theme.ring.opacity(0.7)
                    } else {
                        theme.foreground.opacity(0.10)
                    })
                    .bg(theme.background.opacity(0.94))
                    .shadow(theme.shadow_1())
            })
            .rounded(radius::CARD)
            .key_context(formatting::CONTEXT)
            .child(record_bounds(bounds.clone()))
            .child(self.attachments.clone())
            // Over the whole width on a phone, see below.
            .children((!phone).then(|| self.render_mode_bar(false, cx)).flatten())
            .child(row)
            .children(self.toolbar_open.then(|| self.render_format_toolbar(cx)))
            .children(self.board.clone().map(|board| {
                if phone {
                    let this = cx.weak_entity();
                    return PopoverSheet::new("emoji-board-sheet", board, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.board = None;
                            cx.notify();
                        })
                        .ok();
                    })
                    .into_any_element();
                }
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
                    .into_any_element()
            }));
        let card = self.format_actions(card, cx);
        v_flex()
            .flex_none()
            .when(phone, |el| {
                el.child(self.render_seen_by(cx)).children(
                    self.render_mode_bar(glass.is_some(), cx)
                        .map(|bar| match glass {
                            Some(glass) => on_glass(glass.mode, bar),
                            None => div()
                                .mx(px(PHONE_MARGIN))
                                .mb(px(6.))
                                .child(bar)
                                .into_any_element(),
                        }),
                )
            })
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .max_w(px(COMPOSER_COLUMN_WIDTH))
                    .mx_auto()
                    .px(px(if phone { PHONE_MARGIN } else { 16. }))
                    .children(self.render_autocomplete(px(16.), cx))
                    .child(self.send_later.bar.clone())
                    .children(self.render_unsent(cx))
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
            .when(!phone, |el| el.child(self.render_seen_by(cx)))
            // Clear of the home indicator, or right on the keyboard.
            .when(phone, |el| {
                el.pt(px(4.)).pb(px(8.) + phone::insets().bottom)
            })
    }

    /// The messages of the room that could not be sent, to be put back.
    fn render_unsent(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let room_id = self.composer_room()?.to_owned();
        let view = cx.weak_entity();
        unsent_bar(
            &Place::new(&room_id, None, cx),
            move |message, window, cx| {
                view.update(cx, |this, cx| {
                    this.put_back(&room_id, message, window, cx);
                    this.composer.focus_handle(cx).focus(window, cx);
                })
                .ok();
            },
            cx,
        )
    }

    /// The row of a phone: one round field that holds everything, the ways to add something, the
    /// text, the emoji, and at its end the microphone or, once there is something to send, the
    /// arrow.
    fn phone_composer_row(
        &self,
        glass: Option<NativeView>,
        has_text: bool,
        recording: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        const HEIGHT: f32 = TOUCH_TARGET;
        let theme = cx.theme().clone();
        let scale = f32::from(crate::theme::text_scale(cx)) / 100.;
        let text_starts =
            px(PHONE_EDGE + columns(scale, true).gutter - PHONE_MARGIN - TOUCH_TARGET);
        let end = if has_text && !recording {
            self.send_button(true, cx).into_any_element()
        } else {
            self.voice.clone().into_any_element()
        };
        let add = h_flex()
            .id("attach")
            .flex_none()
            .w(px(TOUCH_TARGET))
            .h(px(HEIGHT))
            .justify_center()
            .child(
                h_flex()
                    .relative()
                    .size(px(30.))
                    .justify_center()
                    .rounded_full()
                    .bg(theme.foreground.opacity(0.1))
                    .child(icon(Icon::Plus, px(20.)))
                    .child(rounded_press_mark(px(15.), theme.ghost_active)),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.add_menu = Some(Default::default());
                cx.notify();
            }));
        let emoji = h_flex()
            .id("emoji")
            .relative()
            .flex_none()
            .w(px(TOUCH_TARGET))
            .h(px(HEIGHT))
            .justify_center()
            .child(icon(Icon::Smile, px(23.)).color(theme.muted_foreground))
            .child(rounded_press_mark(px(HEIGHT / 2.), theme.ghost_active))
            .on_click(
                cx.listener(|this, _, window, cx| this.toggle_board(BoardTab::Emoji, window, cx)),
            );
        h_flex()
            .w_full()
            .items_end()
            .min_h(px(HEIGHT))
            .relative()
            .rounded(px(HEIGHT / 2.))
            .map(|row| match glass {
                Some(glass) => row.occlude().child(div().absolute().inset_0().child(glass)),
                None => row.bg(theme.input_background),
            })
            .when(!recording, |row| {
                row.child(add)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            // Under the text of the messages.
                            .pl(text_starts)
                            .child(self.composer.clone()),
                    )
                    .child(emoji)
            })
            .when(recording, |row| row.justify_end())
            .child(end)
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
        let phone = self.state.read(cx).phone;
        let button = div()
            .id("send")
            .size(px(if phone { 30. } else { 32. }))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .map(|el| {
                if phone {
                    el.m(px(7.)).rounded_full()
                } else {
                    el.rounded(radius::SMALL)
                }
            })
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
            // A long press opens the Send Later menu on a phone.
            .when(!phone, |el| {
                el.tooltip(|_, cx| Tooltip::text(diddy_i18n::text(send_later::SEND_TOOLTIP), cx))
            })
            .child(if phone {
                icon(Icon::ArrowTop, px(18.))
            } else {
                icon(Icon::Send, px(20.))
            });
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
        let placeholder = |name| placeholder(name, PLACEHOLDER_NAME);
        assert_eq!(placeholder("studio-chat"), "Message studio-chat");
        assert_eq!(placeholder(" Mia Chen "), "Message Mia Chen");
        assert_eq!(placeholder("  "), "Send a message...");
        assert_eq!(
            placeholder("very-long-room-name-for-quarterly-planning-and-budget"),
            "Message very-long-room-name-for-quarter…"
        );
    }

    #[test]
    fn the_placeholder_stays_one_line_on_a_phone() {
        assert_eq!(placeholder_room(false, 150), PLACEHOLDER_NAME);
        assert_eq!(placeholder_room(true, 100), 17);
        assert_eq!(placeholder_room(true, 140), 12);
        assert_eq!(
            placeholder("Ruth Abernathy-Goldsworthy", placeholder_room(true, 100)),
            "Message Ruth Abernathy-G…"
        );
    }
}
