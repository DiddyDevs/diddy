//! Before you join: who is in the call, the switches for your microphone,
//! sound and camera, and Join (`CallPrescreen` in the previous client).

use diddy_core::{CallSessionView, CallStatus};
use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, div, px};

use super::widgets::{Tone, control_button, control_card, divider, shadow};
use super::{CallView, join_call};
use crate::components::{Avatar, Button, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, radius};

/// More than this many participants are folded into "+N Others".
const SHOWN: usize = 4;

impl CallView {
    pub(super) fn prescreen(
        &mut self,
        room_id: &str,
        session: Option<CallSessionView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.clone();
        let (prefs, chat_open, joining, error, elsewhere, blocked, users) = {
            let state = state.read(cx);
            let mut seen = std::collections::HashSet::new();
            let users: Vec<String> = state
                .calls
                .participants_in(room_id)
                .iter()
                .filter(|user| seen.insert((*user).clone()))
                .cloned()
                .collect();
            (
                state.calls.prefs,
                state.calls.chat_open,
                state.calls.joining(room_id),
                state.calls.error_in(room_id).map(str::to_owned),
                state
                    .calls
                    .active_room()
                    .is_some_and(|room| room != room_id),
                state.calls.call_blocked_in(room_id),
                users,
            )
        };
        let connecting = joining
            || session
                .as_ref()
                .is_some_and(|session| session.status == CallStatus::Connecting);
        let ended = session.as_ref().and_then(|session| match &session.status {
            CallStatus::Ended(reason) => Some(
                reason
                    .clone()
                    .unwrap_or_else(|| "The call ended.".to_owned()),
            ),
            _ => None,
        });

        let participants = (!users.is_empty()).then(|| {
            let total = users.len();
            let shown = if self.all_members {
                total
            } else {
                total.min(SHOWN)
            };
            let rows = users.iter().take(shown).enumerate().map(|(ix, user_id)| {
                let person = self.person(user_id);
                h_flex()
                    .id(("call-member", ix))
                    .w_full()
                    .min_h(px(48.))
                    .px(px(16.))
                    .py(px(8.))
                    .gap(px(12.))
                    .cursor_pointer()
                    .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
                    .hover(|el| el.bg(theme.list_hover))
                    .child(
                        Avatar::new(person.name.clone())
                            .seed(user_id.clone())
                            .image(person.avatar_url.clone())
                            .person()
                            .size(px(36.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(font_size::CALLOUT - 1.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(person.name),
                    )
            });
            let more = (total > SHOWN).then(|| {
                let remaining = total - shown;
                let label = if self.all_members {
                    "Collapse".to_owned()
                } else if remaining == 1 {
                    "+1 Other".to_owned()
                } else {
                    format!("+{remaining} Others")
                };
                h_flex()
                    .id("call-members-more")
                    .w_full()
                    .min_h(px(48.))
                    .px(px(16.))
                    .py(px(8.))
                    .gap(px(12.))
                    .cursor_pointer()
                    .border_t_1()
                    .border_color(theme.border)
                    .hover(|el| el.bg(theme.list_hover))
                    .text_color(theme.muted_foreground)
                    .text_size(px(font_size::CALLOUT - 1.))
                    .child(div().flex_1().child(label))
                    .child(icon(
                        if self.all_members {
                            Icon::ChevronTop
                        } else {
                            Icon::ChevronBottom
                        },
                        px(16.),
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.all_members = !this.all_members;
                        cx.notify();
                    }))
            });
            v_flex()
                .gap(px(8.))
                .child(
                    h_flex()
                        .justify_between()
                        .px(px(8.))
                        .min_h(px(24.))
                        .child(
                            div()
                                .text_size(px(font_size::CAPTION))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground.opacity(0.6))
                                .child("Participants"),
                        )
                        .child(
                            h_flex()
                                .h(px(22.))
                                .px(px(10.))
                                .gap(px(6.))
                                .rounded_full()
                                .bg(theme.primary_container)
                                .text_color(theme.primary_on_container)
                                .text_size(px(font_size::CAPTION))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(div().size(px(6.)).rounded_full().bg(theme.primary))
                                .child(format!("{total} Live")),
                        ),
                )
                .child(
                    v_flex()
                        .overflow_hidden()
                        .rounded(radius::CARD)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.material)
                        .shadow(shadow(&theme, 1))
                        .children(rows)
                        .children(more),
                )
        });

        let bar = control_card(&theme)
            .shadow(shadow(&theme, 2))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        control_button(
                            "pre-mic",
                            if prefs.microphone {
                                Icon::Mic
                            } else {
                                Icon::MicMute
                            },
                            !prefs.microphone,
                            if prefs.microphone {
                                Tone::Neutral
                            } else {
                                Tone::Critical
                            },
                            if prefs.microphone {
                                "Turn off microphone"
                            } else {
                                "Turn on microphone"
                            },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.calls.prefs.toggle_microphone();
                                cx.notify();
                            });
                        })),
                    )
                    .child(
                        control_button(
                            "pre-sound",
                            if prefs.sound {
                                Icon::Headphone
                            } else {
                                Icon::HeadphoneMute
                            },
                            !prefs.sound,
                            if prefs.sound {
                                Tone::Neutral
                            } else {
                                Tone::Critical
                            },
                            if prefs.sound {
                                "Turn Off Sound"
                            } else {
                                "Turn On Sound"
                            },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.calls.prefs.toggle_sound();
                                cx.notify();
                            });
                        })),
                    ),
            )
            .child(divider(&theme))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        control_button(
                            "pre-camera",
                            if prefs.video {
                                Icon::VideoCamera
                            } else {
                                Icon::VideoCameraMute
                            },
                            prefs.video,
                            if prefs.video {
                                Tone::Primary
                            } else {
                                Tone::Neutral
                            },
                            if prefs.video {
                                "Stop Camera"
                            } else {
                                "Start Camera"
                            },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.update(cx, |state, cx| {
                                state.calls.prefs.video = !state.calls.prefs.video;
                                cx.notify();
                            });
                        })),
                    )
                    .child(self.chat_button(chat_open, cx)),
            )
            .child(
                div().flex_1().flex().child(
                    h_flex()
                        .id("call-join")
                        .flex_1()
                        .h(px(44.))
                        .min_w(px(96.))
                        .px(px(20.))
                        .gap(px(8.))
                        .justify_center()
                        .rounded_full()
                        .bg(theme.primary)
                        .text_color(theme.primary_foreground)
                        .text_size(px(font_size::BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .when(connecting, |el| el.opacity(0.7))
                        .when(blocked.is_some() && !connecting, |el| el.opacity(0.4))
                        .when(blocked.is_none() && !connecting, |el| {
                            el.cursor_pointer()
                                .hover(|el| el.bg(theme.primary_hover))
                                .on_click({
                                    let state = state.clone();
                                    let room_id = room_id.to_owned();
                                    move |_, _, cx| join_call(&state, room_id.clone(), prefs, cx)
                                })
                        })
                        .child(if connecting {
                            Spinner::new()
                                .size(px(20.))
                                .color(theme.primary_foreground)
                                .into_any_element()
                        } else {
                            icon(Icon::Phone, px(20.)).filled(true).into_any_element()
                        })
                        .child("Join"),
                ),
            );

        // A failed join or an ended call keeps the room on this screen until
        // it is closed.
        let dismiss_label = if ended.is_some() {
            Some("Close")
        } else {
            error.is_some().then_some("Dismiss")
        };
        let dismiss = dismiss_label.filter(|_| !connecting).map(|label| {
            let state = state.clone();
            let room_id = room_id.to_owned();
            div().flex().justify_center().child(
                Button::new("call-dismiss", label)
                    .ghost()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |state, cx| {
                            state.calls.dismiss(&room_id);
                            cx.notify();
                        });
                    }),
            )
        });

        let message = if let Some(error) = error {
            Some((error, theme.danger))
        } else if let Some(reason) = blocked.clone() {
            Some((reason, theme.warning))
        } else if elsewhere {
            Some((
                "You're in another call \u{2014} Joining will end it for you.".to_owned(),
                theme.warning,
            ))
        } else if let Some(reason) = ended {
            Some((reason, theme.muted_foreground))
        } else if users.is_empty() {
            Some((
                "Voice chat\u{2019}s empty \u{2014} Be the first to hop in!".to_owned(),
                theme.muted_foreground,
            ))
        } else {
            None
        };

        div()
            .id("call-prescreen")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py(px(24.))
            .pl(px(24.))
            // The previous client's scroll area keeps a 16 px gutter on the right.
            .pr(px(40.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(400.))
                    .gap(px(16.))
                    .children(participants)
                    .child(bar)
                    .child(
                        div()
                            .min_h(px(20.))
                            .px(px(8.))
                            .text_center()
                            .text_size(px(font_size::CALLOUT - 1.))
                            .children(
                                message.map(|(text, color)| div().text_color(color).child(text)),
                            ),
                    )
                    .children(dismiss),
            )
            .into_any_element()
    }
}
