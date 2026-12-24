//! The open room: its header, the messages and the composer.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, ElementId, Focusable as _, FontWeight, MouseButton, Window, div,
    list, px,
};

use super::Diddy;
use super::sidebar::{avatar, room_glyph};
use crate::components::{EmptyState, IconButton, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::matrix::Command;
use crate::rules::flow::Event;
use crate::rules::timeline::{Body, Message, Row, Sending, fallback};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// The avatar of a group of messages and the gap after it.
const AVATAR: f32 = 36.;
const GUTTER: f32 = 54.;

impl Diddy {
    pub(super) fn room_pane(
        &mut self,
        narrow: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let pane = v_flex().flex_1().min_w_0().h_full().bg(theme.background);
        let Some(open) = self.flow.open().cloned() else {
            return pane
                .justify_center()
                .child(EmptyState::new(
                    Icon::Hash,
                    diddy_i18n::t!("Select a room to start chatting"),
                ))
                .into_any_element();
        };
        let room = self.rooms.iter().find(|room| room.id == open.room).cloned();
        let header = h_flex()
            .flex_none()
            .h(px(52.))
            .px(px(12.))
            .gap(px(10.))
            .border_b_1()
            .border_color(theme.card_line)
            .when(narrow, |el| {
                el.child(
                    IconButton::new("back", Icon::ArrowLeft, diddy_i18n::t!("Back")).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.event(Event::Close, window, cx);
                        }),
                    ),
                )
            })
            .children(room.map(|room| {
                let tile = if room.direct {
                    avatar(
                        &room.name,
                        32.,
                        theme.background,
                        theme.user_color(&room.id),
                    )
                } else {
                    h_flex()
                        .flex_none()
                        .justify_center()
                        .size(px(32.))
                        .rounded(radius::SMALL)
                        .bg(theme.surface_variant)
                        .child(icon(room_glyph(&room), px(18.)).color(theme.muted_foreground))
                };
                let members = (!room.direct).then(|| {
                    diddy_i18n::tn!("{{count}} member", "{{count}} members", room.members)
                });
                let about = match (members, room.topic.clone()) {
                    (Some(members), Some(topic)) => Some(format!("{members} · {topic}")),
                    (members, topic) => members.or(topic),
                };
                h_flex().flex_1().min_w_0().gap(px(10.)).child(tile).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(fs(font_size::CALLOUT))
                                .line_height(fs(19.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(room.name.clone()),
                        )
                        .children(about.map(|about| {
                            div()
                                .truncate()
                                .text_size(fs(font_size::CAPTION))
                                .line_height(fs(16.))
                                .text_color(theme.muted_foreground)
                                .child(about)
                        })),
                )
            }));

        let messages = if open.loading {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new().size(px(24.)))
        } else {
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    list(
                        self.list.clone(),
                        cx.processor(|this, ix: usize, _, cx| this.row(ix, cx)),
                    )
                    .size_full(),
                )
                .when(open.paging, |el| {
                    el.child(
                        h_flex()
                            .absolute()
                            .top(px(8.))
                            .left_0()
                            .w_full()
                            .justify_center()
                            .child(
                                div()
                                    .p(px(6.))
                                    .rounded_full()
                                    .bg(theme.popover)
                                    .shadow(theme.shadow_1())
                                    .child(Spinner::new().size(px(16.))),
                            ),
                    )
                })
        };

        let composer = self.inputs.composer.clone();
        let focused = composer.clone();
        let empty = composer.read(cx).value().trim().is_empty();
        let composer = div().flex_none().px(px(16.)).pb(px(16.)).pt(px(4.)).child(
            h_flex()
                .items_end()
                .gap(px(6.))
                .p(px(6.))
                .rounded(radius::PANEL)
                .bg(theme.input_background)
                .border_1()
                .border_color(theme.input_border)
                .child(
                    div()
                        .id("composer")
                        .flex_1()
                        .min_w_0()
                        .max_h(fs(200.))
                        .overflow_y_scroll()
                        .px(px(8.))
                        .py(px(6.))
                        .text_size(fs(font_size::CALLOUT))
                        .cursor_text()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            window.focus(&focused.focus_handle(cx), cx);
                        })
                        .child(composer),
                )
                .child(
                    IconButton::new("send", Icon::Send, diddy_i18n::t!("Send"))
                        .disabled(empty)
                        .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                ),
        );

        pane.child(header)
            .child(messages)
            .child(composer)
            .into_any_element()
    }

    fn row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(row) = self.rows.get(ix) else {
            return div().into_any_element();
        };
        match row {
            Row::Start => h_flex()
                .w_full()
                .justify_center()
                .px(px(16.))
                .py(px(16.))
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::t!("This is the beginning of the conversation"))
                .into_any_element(),
            Row::Day { label, .. } => {
                let line = || div().flex_1().h(px(1.)).bg(theme.card_line);
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .px(px(16.))
                    .pt(px(14.))
                    .pb(px(2.))
                    .child(line())
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(label.clone()),
                    )
                    .child(line())
                    .into_any_element()
            }
            Row::Message {
                message,
                header,
                time,
            } => {
                let color = theme.user_color(&message.sender_id);
                let content = v_flex()
                    .flex_1()
                    .min_w_0()
                    .when(*header, |el| {
                        el.child(
                            h_flex()
                                .gap(px(8.))
                                .items_baseline()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(fs(font_size::CALLOUT))
                                        .line_height(fs(20.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color)
                                        .child(message.sender_name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(fs(font_size::CAPTION2))
                                        .text_color(theme.muted_foreground)
                                        .child(time.clone()),
                                ),
                        )
                    })
                    .child(body(message, &theme))
                    .when(message.sending == Sending::Failed, |el| {
                        el.child(failed(message, &theme, cx))
                    });
                let row = h_flex().w_full().items_start().px(px(16.)).py(px(1.));
                if *header {
                    row.pt(px(12.))
                        .gap(px(GUTTER - AVATAR))
                        .child(avatar(
                            &message.sender_name,
                            AVATAR,
                            theme.background,
                            color,
                        ))
                        .child(content)
                        .into_any_element()
                } else {
                    row.child(div().flex_none().w(px(GUTTER)))
                        .child(content)
                        .into_any_element()
                }
            }
        }
    }
}

fn body(message: &Message, theme: &Theme) -> Div {
    let text = div()
        .w_full()
        .min_w_0()
        .text_size(fs(font_size::CALLOUT))
        .line_height(fs(22.))
        .when(message.sending == Sending::Sending, |el| el.opacity(0.55));
    let edited = message.edited.then(|| {
        div()
            .text_size(fs(font_size::CAPTION2))
            .line_height(fs(14.))
            .text_color(theme.muted_foreground)
            .child(diddy_i18n::t!("(edited)"))
    });
    let shown = match &message.body {
        Body::Text(words) => text.child(words.clone()),
        Body::Notice(words) => text.text_color(theme.muted_foreground).child(words.clone()),
        Body::Emote(words) => text
            .italic()
            .child(format!("{} {words}", message.sender_name)),
        other => text
            .italic()
            .text_color(theme.muted_foreground)
            .child(fallback(other).unwrap_or_default()),
    };
    v_flex().w_full().child(shown).children(edited)
}

/// Under a message that could not be sent.
fn failed(message: &Message, theme: &Theme, cx: &mut Context<Diddy>) -> Div {
    let link = |id: &str, label: &'static str, command: fn(String) -> Command| {
        let key = message.key.clone();
        div()
            .id(ElementId::Name(format!("{id}-{}", message.key).into()))
            .cursor_pointer()
            .text_color(theme.link)
            .hover(|el| el.underline())
            .child(label)
            .on_click(cx.listener(move |this, _, _, _| this.tell_room(command(key.clone()))))
    };
    h_flex()
        .gap(px(8.))
        .text_size(fs(font_size::CAPTION))
        .text_color(theme.danger)
        .child(diddy_i18n::t!("Not sent"))
        .child(link("retry", diddy_i18n::t!("Retry"), Command::Retry))
        .child(link("discard", diddy_i18n::t!("Discard"), Command::Discard))
}
