//! A device-wide introduction to Matrix, separate from the per-account
//! profile and space setup in `onboarding`.

use gpui::prelude::*;
use gpui::{
    DismissEvent, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, Window, actions, div, px,
};

use crate::components::{Button, Modal, h_flex, v_flex};
use crate::settings;
use crate::startup_dialogs_model::sheet_width;
use crate::theme::ActiveTheme as _;
use diddy_i18n::{t, t_mark};

actions!(diddy, [OpenIntro]);

/// Whether the introduction is open, for the "Welcome to Diddy" guide, which
/// waits for it (see `startup_dialogs_model`).
#[derive(Default)]
pub(crate) struct IntroOpen(pub bool);

impl gpui::Global for IntroOpen {}

/// The widest the introduction's sheet gets.
const WIDTH: f32 = 540.;

pub(super) const TITLE: &str = t_mark!("Matrix for people coming from Discord");

struct Step {
    title: &'static str,
    lead: &'static str,
    points: &'static [(&'static str, &'static str)],
}

const STEPS: [Step; 5] = [
    Step {
        title: t_mark!("Welcome to Matrix"),
        lead: t_mark!(
            "Diddy is a chat app for Matrix, an open network that works a lot like email."
        ),
        points: &[
            (
                t_mark!("Homeserver"),
                t_mark!(
                    "Your account lives on a server you choose. Diddy is the app you use to connect to it."
                ),
            ),
            (
                t_mark!("Your Matrix ID"),
                t_mark!(
                    "In @alex:example.org, alex is your username and example.org is your server name."
                ),
            ),
            (
                t_mark!("Federation"),
                t_mark!("You can chat with people who have accounts on other Matrix servers."),
            ),
        ],
    },
    Step {
        title: t_mark!("Discord terms in Matrix"),
        lead: t_mark!("Here’s where to find the things you already use on Discord."),
        points: &[
            (
                t_mark!("Discord server → Space"),
                t_mark!("A space groups related rooms together."),
            ),
            (
                t_mark!("Channel → Room"),
                t_mark!("Rooms host text chats and calls with voice, video and screen sharing."),
            ),
            (
                t_mark!("DM → Direct message"),
                t_mark!("Start a private conversation with another person."),
            ),
            (
                t_mark!("Roles → Permissions"),
                t_mark!("Each room has its own power levels for members, moderators and admins."),
            ),
        ],
    },
    Step {
        title: t_mark!("Encryption and keys"),
        lead: t_mark!("In an encrypted room, your devices need keys to read messages."),
        points: &[
            (
                t_mark!("End-to-end encryption"),
                t_mark!(
                    "Only participants’ devices can read the conversation. Even the server admin can’t decrypt it."
                ),
            ),
            (
                t_mark!("Verify new devices"),
                t_mark!(
                    "Open Settings → Devices to verify a new session and recover your message history."
                ),
            ),
            (
                t_mark!("Save your recovery key"),
                t_mark!(
                    "Keep it somewhere safe. If you lose it and all your verified devices, you may lose access to older messages."
                ),
            ),
        ],
    },
    Step {
        title: t_mark!("What Diddy can do"),
        lead: t_mark!("Diddy brings familiar Discord features to Matrix."),
        points: &[
            (
                t_mark!("Calls"),
                t_mark!("Join a call room to talk, turn on your camera or share your screen."),
            ),
            (
                t_mark!("Profile"),
                t_mark!(
                    "Personalise your profile card with a banner, badges, a font and a status."
                ),
            ),
            (
                t_mark!("Voice messages"),
                t_mark!(
                    "Use the microphone beside the message box to record and send a voice message."
                ),
            ),
        ],
    },
    Step {
        title: t_mark!("What’s different"),
        lead: t_mark!("What you see depends on your app and homeserver."),
        points: &[
            (
                t_mark!("No Nitro or server boosts"),
                t_mark!("Matrix has no network-wide paid upgrades."),
            ),
            (
                t_mark!("Diddy profiles"),
                t_mark!(
                    "People using Diddy in the same profile data room can see your full card. Other apps may show just your name and avatar."
                ),
            ),
            (
                t_mark!("Server rules"),
                t_mark!("Your homeserver can limit room creation, uploads and calls."),
            ),
            (
                t_mark!("Presence"),
                t_mark!("Servers can limit who sees your online status and activity."),
            ),
        ],
    },
];

/// The first Back is Skip and the last Next is Done. Both dismiss the tour.
fn destination(step: usize, forward: bool) -> Option<usize> {
    if forward {
        (step + 1 < STEPS.len()).then_some(step + 1)
    } else {
        step.checked_sub(1)
    }
}

pub(super) struct Intro {
    focus: FocusHandle,
    step: usize,
}

impl EventEmitter<DismissEvent> for Intro {}

impl Intro {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self { focus, step: 0 }
    }

    fn close(&self, cx: &mut Context<Self>) {
        if !settings::current(cx).matrix_intro_seen {
            settings::edit(cx, |s| s.matrix_intro_seen = true);
        }
        cx.emit(DismissEvent);
    }

    fn go(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(step) = destination(self.step, forward) {
            self.step = step;
            cx.notify();
        } else {
            self.close(cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.close(cx),
            "enter" | "right" => self.go(true, cx),
            "left" if self.step > 0 => self.go(false, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for Intro {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let step = &STEPS[self.step];
        let last = destination(self.step, true).is_none();
        let body = v_flex()
            .id(("intro-step", self.step))
            .max_h((window.viewport_size().height - px(200.)).max(px(180.)))
            .overflow_y_scroll()
            .gap(px(12.))
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::text(step.title)),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::text(step.lead)),
            )
            .children(step.points.iter().map(|&(label, text)| {
                v_flex()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::text(label)),
                    )
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::text(text)),
                    )
            }));
        let dots = h_flex()
            .gap(px(6.))
            .justify_center()
            .children((0..STEPS.len()).map(|i| {
                div().size(px(7.)).rounded_full().bg(if self.step == i {
                    theme.primary
                } else {
                    theme.border
                })
            }));
        let modal = Modal::new(
            "matrix-intro",
            format!(
                "{} · {}/{}",
                diddy_i18n::text(TITLE),
                self.step + 1,
                STEPS.len()
            ),
        )
        .width(px(sheet_width(
            f32::from(window.viewport_size().width),
            WIDTH,
        )))
        .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
        .child(body)
        .child(dots)
        .footer(
            Button::new(
                "intro-back",
                if self.step == 0 {
                    t!("Skip")
                } else {
                    t!("Back")
                },
            )
            .secondary()
            .on_click(cx.listener(|this, _, _, cx| this.go(false, cx))),
        )
        .footer(
            Button::new("intro-next", if last { t!("Done") } else { t!("Next") })
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.go(true, cx))),
        );
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(modal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipping_and_finishing_close_the_tour() {
        assert_eq!(destination(0, false), None);
        for i in 0..4 {
            assert_eq!(destination(i, true), Some(i + 1));
            assert_eq!(destination(i + 1, false), Some(i));
        }
        assert_eq!(destination(4, true), None);
    }

    #[test]
    fn the_tour_introduces_matrix_before_diddy_features() {
        assert_eq!(
            STEPS.map(|s| s.title),
            [
                "Welcome to Matrix",
                "Discord terms in Matrix",
                "Encryption and keys",
                "What Diddy can do",
                "What’s different",
            ]
        );
    }
}
