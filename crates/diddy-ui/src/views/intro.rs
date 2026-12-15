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

actions!(diddy, [OpenIntro]);

/// Whether the introduction is open, for the "Welcome to Diddy" guide, which
/// waits for it (see `startup_dialogs_model`).
#[derive(Default)]
pub(crate) struct IntroOpen(pub bool);

impl gpui::Global for IntroOpen {}

/// The widest the introduction's sheet gets.
const WIDTH: f32 = 540.;

pub(super) const TITLE: &str = "Matrix for people coming from Discord";

struct Step {
    title: &'static str,
    lead: &'static str,
    points: &'static [(&'static str, &'static str)],
}

const STEPS: [Step; 5] = [
    Step {
        title: "Welcome to Matrix",
        lead: "Diddy is a chat app for Matrix, an open network that works a lot like email.",
        points: &[
            (
                "Homeserver",
                "Your account lives on a server you choose. Diddy is the app you use to connect to it.",
            ),
            (
                "Your Matrix ID",
                "In @alex:example.org, alex is your username and example.org is your server name.",
            ),
            (
                "Federation",
                "You can chat with people who have accounts on other Matrix servers.",
            ),
        ],
    },
    Step {
        title: "Discord terms in Matrix",
        lead: "Here’s where to find the things you already use on Discord.",
        points: &[
            (
                "Discord server → Space",
                "A space groups related rooms together.",
            ),
            (
                "Channel → Room",
                "Rooms host text chats and calls with voice, video and screen sharing.",
            ),
            (
                "DM → Direct message",
                "Start a private conversation with another person.",
            ),
            (
                "Roles → Permissions",
                "Each room has its own power levels for members, moderators and admins.",
            ),
        ],
    },
    Step {
        title: "Encryption and keys",
        lead: "In an encrypted room, your devices need keys to read messages.",
        points: &[
            (
                "End-to-end encryption",
                "Only participants’ devices can read the conversation. Even the server admin can’t decrypt it.",
            ),
            (
                "Verify new devices",
                "Open Settings → Devices to verify a new session and recover your message history.",
            ),
            (
                "Save your recovery key",
                "Keep it somewhere safe. If you lose it and all your verified devices, you may lose access to older messages.",
            ),
        ],
    },
    Step {
        title: "What Diddy can do",
        lead: "Diddy brings familiar Discord features to Matrix.",
        points: &[
            (
                "Calls",
                "Join a call room to talk, turn on your camera or share your screen.",
            ),
            (
                "Profile",
                "Personalise your profile card with a banner, badges, a font and a status.",
            ),
            (
                "Voice messages",
                "Use the microphone beside the message box to record and send a voice message.",
            ),
        ],
    },
    Step {
        title: "What’s different",
        lead: "What you see depends on your app and homeserver.",
        points: &[
            (
                "No Nitro or server boosts",
                "Matrix has no network-wide paid upgrades.",
            ),
            (
                "Diddy profiles",
                "People using Diddy in the same profile data room can see your full card. Other apps may show just your name and avatar.",
            ),
            (
                "Server rules",
                "Your homeserver can limit room creation, uploads and calls.",
            ),
            (
                "Presence",
                "Servers can limit who sees your online status and activity.",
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
                    .child(step.title),
            )
            .child(div().text_color(theme.muted_foreground).child(step.lead))
            .children(step.points.iter().map(|&(label, text)| {
                v_flex()
                    .gap(px(2.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                    .child(div().text_color(theme.muted_foreground).child(text))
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
            format!("{TITLE} · {}/{}", self.step + 1, STEPS.len()),
        )
        .width(px(sheet_width(
            f32::from(window.viewport_size().width),
            WIDTH,
        )))
        .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
        .child(body)
        .child(dots)
        .footer(
            Button::new("intro-back", if self.step == 0 { "Skip" } else { "Back" })
                .secondary()
                .on_click(cx.listener(|this, _, _, cx| this.go(false, cx))),
        )
        .footer(
            Button::new("intro-next", if last { "Done" } else { "Next" })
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
