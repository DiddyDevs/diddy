use diddy_core::settings::CallDeviceKind;
use diddy_core::{CallSessionView, CallStatus};
use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, Stateful, div, px};

use super::controls::sound_label;
use super::mic_check::MicCheck;
use super::widgets::{Tone, control_button, split};
use super::words::{Problem, end_problem, join_problem, people_line};
use super::{CallView, join_call};
use crate::avatar_motion_model::AvatarPlace;
use crate::components::{Avatar, Button, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::state::on_phone;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

/// Avatars next to the sentence that says who is in the call.
const FACES: usize = 4;
const WIDTH: f32 = 460.;

/// A failed join or a call that broke, as a card with what to do.
pub(super) fn problem_card(problem: &Problem, theme: &Theme) -> gpui::Div {
    v_flex()
        .w_full()
        .items_center()
        .gap(px(6.))
        .px(px(24.))
        .py(px(24.))
        .rounded(radius::PANEL)
        .bg(theme.danger.opacity(0.09))
        .text_center()
        .child(
            div()
                .size(px(44.))
                .mb(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::ROW)
                .bg(theme.danger.opacity(0.16))
                .child(
                    icon(Icon::Warning, px(22.))
                        .filled(true)
                        .color(theme.danger),
                ),
        )
        .child(
            div()
                .text_size(fs(font_size::CALLOUT))
                .line_height(fs(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(problem.title.clone()),
        )
        .child(
            div()
                .text_size(fs(font_size::BODY))
                .line_height(fs(19.))
                .text_color(theme.foreground.opacity(0.8))
                .child(problem.text.clone()),
        )
        .children(problem.detail.clone().map(|detail| {
            div()
                .max_w_full()
                .mt(px(4.))
                .text_size(fs(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(detail)
        }))
}

/// A line over the button that says what joining means.
fn hint(glyph: Icon, text: String, theme: &Theme) -> gpui::Div {
    h_flex()
        .w_full()
        .gap(px(8.))
        .px(px(12.))
        .py(px(8.))
        .rounded(radius::CONTROL)
        .bg(theme.warning.opacity(0.12))
        .text_size(fs(font_size::BODY))
        .child(icon(glyph, px(16.)).color(theme.warning))
        .child(div().flex_1().min_w_0().child(text))
}

impl CallView {
    /// The room, and who is in its call; a click lists everybody.
    fn call_title(
        &self,
        room_id: &str,
        users: &[String],
        failed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let room = {
            let state = self.state.read(cx);
            let room = state.rooms.iter().find(|room| room.id == room_id);
            room.map(|room| {
                let partner = room.dm_user_id.as_deref().filter(|_| room.is_direct);
                let picture = super::room_picture(state, room);
                let seed = partner.unwrap_or(&room.id).to_owned();
                (room.title().to_owned(), picture, seed, partner.is_some())
            })
        };
        let names: Vec<_> = users
            .iter()
            .take(2)
            .map(|user| self.person(user).name)
            .collect();
        let line = people_line(&names, users.len()).unwrap_or_else(|| {
            diddy_i18n::t!("Nobody is in the call yet. Be the first to hop in!").to_owned()
        });
        let faces = users.iter().take(FACES).enumerate().map(|(index, user)| {
            let person = self.person(user);
            // A ring in the colour of the surface parts the overlapping faces.
            div()
                .when(index > 0, |el| el.ml(px(-8.)))
                .p(px(2.))
                .rounded_full()
                .bg(theme.background)
                .child(
                    Avatar::new(person.name)
                        .seed(user.clone())
                        .place(AvatarPlace::Calls)
                        .image(person.avatar_url)
                        .size(px(24.)),
                )
        });
        let hover = theme.list_hover;
        let who = h_flex()
            .id("call-members-more")
            .max_w_full()
            .gap(px(8.))
            .px(px(8.))
            .py(px(4.))
            .rounded(radius::SMALL)
            .text_size(fs(font_size::BODY))
            .text_color(theme.foreground.opacity(0.75))
            .when(!users.is_empty(), |el| {
                el.child(h_flex().flex_none().children(faces))
            })
            .child(div().min_w_0().child(line));
        // Two people are named already.
        let who = if users.len() > 2 {
            focus::control(who, &theme)
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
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
        } else {
            who
        };
        let all = (self.all_members && users.len() > 2).then(|| {
            let rows = users.iter().enumerate().map(|(index, user)| {
                let person = self.person(user);
                h_flex()
                    .id(("call-member", index))
                    .min_h(fs(36.))
                    .px(px(12.))
                    .gap(px(10.))
                    .text_size(fs(font_size::BODY))
                    .child(
                        Avatar::new(person.name.clone())
                            .seed(user.clone())
                            .place(AvatarPlace::Calls)
                            .image(person.avatar_url)
                            .size(px(24.)),
                    )
                    .child(div().min_w_0().truncate().child(person.name))
            });
            v_flex()
                .id("call-members")
                .w_full()
                .max_h(px(200.))
                .py(px(4.))
                .overflow_y_scroll()
                .rounded(radius::ROW)
                .bg(theme.surface_variant.opacity(0.6))
                .children(rows)
        });
        v_flex()
            .w_full()
            .items_center()
            .gap(px(4.))
            .children(room.map(|(name, picture, seed, direct)| {
                v_flex()
                    .max_w_full()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        Avatar::new(name.clone())
                            .seed(seed)
                            .image(picture)
                            .size(px(56.))
                            .when(!direct, |avatar| avatar.radius(radius::PANEL)),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(fs(font_size::TITLE2))
                            .line_height(fs(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
            }))
            // Nobody is invited to a call that does not work.
            .when(!failed || !users.is_empty(), |el| el.child(who))
            .children(all)
    }

    /// How we will look to the others, with the microphone check.
    fn own_preview(&self, room_id: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let own_id = state.own_user_id().unwrap_or_default().to_owned();
        let picture = state.own_avatar_url.clone();
        let name = state
            .profile(&own_id)
            .map_or_else(|| self.person(&own_id).name, |p| p.name().to_owned());
        let prefs = state.calls.prefs;
        let check = self.mic_check.as_ref().map(|(_, check)| check.clone());
        let below = if !prefs.microphone {
            h_flex()
                .gap(px(6.))
                .text_size(fs(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child(icon(Icon::MicMute, px(16.)))
                .child(diddy_i18n::t!("You join muted"))
                .into_any_element()
        } else {
            v_flex()
                .items_center()
                .gap(px(8.))
                .children(check)
                .child(self.mic_check_button(room_id, cx))
                .into_any_element()
        };
        v_flex()
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(24.))
            .rounded(radius::PANEL)
            .bg(theme.surface_variant)
            .child(
                Avatar::new(name)
                    .seed(own_id)
                    .place(AvatarPlace::Calls)
                    .image(picture)
                    .size(px(96.)),
            )
            .when(prefs.video, |el| {
                el.child(
                    h_flex()
                        .gap(px(6.))
                        .text_size(fs(font_size::BODY))
                        .child(icon(Icon::VideoCamera, px(16.)).color(theme.primary))
                        .child(diddy_i18n::t!("Your camera starts when you join")),
                )
            })
            .child(below)
    }

    pub(super) fn mic_check_button(&self, room_id: &str, cx: &mut Context<Self>) -> Button {
        let checking = self.mic_check.is_some();
        let room_id = room_id.to_owned();
        Button::new(
            "call-check-mic",
            if checking {
                diddy_i18n::t!("Stop the check")
            } else {
                diddy_i18n::t!("Check microphone")
            },
        )
        .when(!checking, |button| button.before(icon(Icon::Mic, px(16.))))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.mic_check = if this.mic_check.is_some() {
                None
            } else {
                Some((room_id.clone(), cx.new(MicCheck::new)))
            };
            cx.notify();
        }))
    }

    /// The switches the call starts with, and their devices.
    fn join_switches(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chat_open = self.state.read(cx).calls.chat_open;
        h_flex()
            .justify_center()
            .gap(px(8.))
            .child(self.join_switch(CallDeviceKind::Microphone, cx))
            .child(self.join_switch(CallDeviceKind::Speakers, cx))
            .child(self.join_switch(CallDeviceKind::Camera, cx))
            .child(self.chat_button(chat_open, cx))
    }

    /// Whether the call starts with the microphone, the sound or the camera.
    pub(super) fn join_switch(
        &self,
        kind: CallDeviceKind,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let prefs = self.state.read(cx).calls.prefs;
        let tone = |off: bool| {
            if off { Tone::Critical } else { Tone::Neutral }
        };
        match kind {
            CallDeviceKind::Microphone => split(
                "pre-mic-split",
                control_button(
                    "pre-mic",
                    if prefs.microphone {
                        Icon::Mic
                    } else {
                        Icon::MicMute
                    },
                    !prefs.microphone,
                    tone(!prefs.microphone),
                    if prefs.microphone {
                        diddy_i18n::t!("Turn off microphone")
                    } else {
                        diddy_i18n::t!("Turn on microphone")
                    },
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.mic_check = None;
                    this.state.update(cx, |state, cx| {
                        state.calls.prefs.toggle_microphone();
                        cx.notify();
                    });
                })),
                self.device_chevron(CallDeviceKind::Microphone, tone(!prefs.microphone), cx),
                cx,
            ),
            CallDeviceKind::Speakers => split(
                "pre-sound-split",
                control_button(
                    "pre-sound",
                    if prefs.sound {
                        Icon::Headphone
                    } else {
                        Icon::HeadphoneMute
                    },
                    !prefs.sound,
                    tone(!prefs.sound),
                    sound_label(!prefs.sound),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state.update(cx, |state, cx| {
                        state.calls.prefs.toggle_sound();
                        if !state.calls.prefs.microphone {
                            this.mic_check = None;
                        }
                        cx.notify();
                    });
                })),
                self.device_chevron(CallDeviceKind::Speakers, tone(!prefs.sound), cx),
                cx,
            ),
            CallDeviceKind::Camera => {
                let camera_tone = if prefs.video {
                    Tone::Primary
                } else {
                    Tone::Neutral
                };
                split(
                    "pre-camera-split",
                    control_button(
                        "pre-camera",
                        if prefs.video {
                            Icon::VideoCamera
                        } else {
                            Icon::VideoCameraMute
                        },
                        prefs.video,
                        camera_tone,
                        if prefs.video {
                            diddy_i18n::t!("Turn off camera")
                        } else {
                            diddy_i18n::t!("Turn on camera")
                        },
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |state, cx| {
                            state.calls.prefs.video = !state.calls.prefs.video;
                            cx.notify();
                        });
                    })),
                    self.device_chevron(CallDeviceKind::Camera, camera_tone, cx),
                    cx,
                )
            }
        }
    }

    /// The room's call before we are in it, while we get in, and after it
    /// broke or could not be joined.
    pub(super) fn prescreen(
        &mut self,
        room_id: &str,
        session: Option<CallSessionView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.clone();
        let calls = &state.read(cx).calls;
        let users: Vec<String> = {
            let mut seen = std::collections::HashSet::new();
            let users = calls.participants_in(room_id).iter();
            users.filter(|user| seen.insert(*user)).cloned().collect()
        };
        let prefs = calls.prefs;
        let elsewhere = calls.active_room().is_some_and(|room| room != room_id);
        let blocked = calls.call_blocked_in(room_id);
        let connecting = calls.joining(room_id)
            || session
                .as_ref()
                .is_some_and(|session| session.status == CallStatus::Connecting);
        let ended = session.as_ref().and_then(|session| match &session.status {
            CallStatus::Ended(reason) => Some(end_problem(*reason)),
            _ => None,
        });
        let problem = calls
            .error_in(room_id)
            .map(|message| join_problem(calls.failure_in(room_id), message))
            .or(ended)
            .filter(|_| !connecting);
        let again = problem.as_ref().is_some_and(|problem| problem.again);
        let can_join = blocked.is_none() && problem.as_ref().is_none_or(|p| p.again);

        let join = Button::new(
            "call-join",
            if connecting {
                diddy_i18n::t!("Joining\u{2026}")
            } else if again {
                diddy_i18n::t!("Try again")
            } else {
                diddy_i18n::t!("Join call")
            },
        )
        .primary()
        .large()
        .loading(connecting)
        .disabled(!can_join && !connecting)
        .when(!connecting && !again, |button| {
            button.before(icon(Icon::Phone, px(20.)).filled(true))
        })
        .on_click({
            let (state, room_id) = (state.clone(), room_id.to_owned());
            move |_, _, cx| join_call(&state, room_id.clone(), prefs, cx)
        });
        // A failed join or a call that broke keeps the room on this screen
        // until it is closed.
        let dismiss = problem.is_some().then(|| {
            let (state, room_id) = (state.clone(), room_id.to_owned());
            Button::new("call-dismiss", diddy_i18n::t!("Back to the messages"))
                .large()
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        state.calls.dismiss(&room_id);
                        cx.notify();
                    });
                })
        });
        let hint = match (blocked, elsewhere) {
            (Some(reason), _) => Some(hint(Icon::Lock, reason, &theme)),
            (None, true) => Some(hint(
                Icon::Info,
                diddy_i18n::t!("You're in another call. Joining this one ends it.").to_owned(),
                &theme,
            )),
            _ => None,
        };
        if on_phone(cx) {
            let join = (!connecting).then_some(join);
            return self.phone_prescreen(room_id, &users, problem, hint, dismiss, join, cx);
        }
        let title = self.call_title(room_id, &users, problem.is_some(), cx);
        let body = match &problem {
            Some(problem) => problem_card(problem, &theme).into_any_element(),
            None => v_flex()
                .w_full()
                .gap(px(16.))
                .child(self.own_preview(room_id, cx))
                .child(self.join_switches(cx))
                .into_any_element(),
        };
        div()
            .id("call-prescreen")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(WIDTH))
                            .items_center()
                            .gap(px(20.))
                            .child(title)
                            .child(body)
                            .children(hint)
                            .child(
                                h_flex()
                                    .justify_center()
                                    .gap(px(12.))
                                    .children(dismiss)
                                    .child(join),
                            ),
                    ),
            )
            .into_any_element()
    }
}
