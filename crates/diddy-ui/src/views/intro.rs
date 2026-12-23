//! A device-wide introduction to Matrix, separate from the per-account
//! profile and space setup in `onboarding`.

use gpui::prelude::*;
use gpui::{
    DismissEvent, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, Window, actions, div, px,
};

use crate::components::{Button, Modal, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings;
use crate::startup_dialogs_model::sheet_width;
use crate::theme::{ActiveTheme as _, fs};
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
    icon: Icon,
    title: &'static str,
    lead: &'static str,
    points: &'static [(&'static str, &'static str)],
}

const STEPS: [Step; 5] = [
    Step {
        icon: Icon::Globe,
        title: t_mark!("Welcome to Matrix"),
        lead: t_mark!("An open chat network that works a lot like email."),
        points: &[
            (
                t_mark!("Homeserver"),
                t_mark!("Your account lives on a server you choose."),
            ),
            (
                t_mark!("Your Matrix ID"),
                t_mark!("@alex:example.org is alex on example.org."),
            ),
            (
                t_mark!("Federation"),
                t_mark!("You can chat with people on other servers."),
            ),
        ],
    },
    Step {
        icon: Icon::Space,
        title: t_mark!("Discord terms in Matrix"),
        lead: t_mark!("The things you know, by another name."),
        points: &[
            (
                t_mark!("Discord server → Space"),
                t_mark!("Groups related rooms."),
            ),
            (
                t_mark!("Channel → Room"),
                t_mark!("Chat, calls and screen sharing."),
            ),
            (
                t_mark!("DM → Direct message"),
                t_mark!("A private conversation."),
            ),
            (
                t_mark!("Roles → Permissions"),
                t_mark!("Power levels per room."),
            ),
        ],
    },
    Step {
        icon: Icon::ShieldLock,
        title: t_mark!("Encryption and keys"),
        lead: t_mark!("Encrypted rooms need keys on your devices."),
        points: &[
            (
                t_mark!("End-to-end encryption"),
                t_mark!("Only participants can read along, not even the server admin."),
            ),
            (
                t_mark!("Verify new devices"),
                t_mark!("In Settings → Devices, to get your history back."),
            ),
            (
                t_mark!("Save your recovery key"),
                t_mark!("Without it and your verified devices, old messages are lost."),
            ),
        ],
    },
    Step {
        icon: Icon::Star,
        title: t_mark!("What Diddy can do"),
        lead: t_mark!("Familiar Discord features on Matrix."),
        points: &[
            (
                t_mark!("Calls"),
                t_mark!("Talk, turn on your camera or share your screen."),
            ),
            (
                t_mark!("Profile"),
                t_mark!("A banner, badges, a font and a status."),
            ),
            (
                t_mark!("Voice messages"),
                t_mark!("Record with the microphone next to the message box."),
            ),
        ],
    },
    Step {
        icon: Icon::Info,
        title: t_mark!("What’s different"),
        lead: t_mark!("Some things depend on your app and server."),
        points: &[
            (
                t_mark!("No Nitro or server boosts"),
                t_mark!("Matrix has no paid upgrades."),
            ),
            (
                t_mark!("Diddy profiles"),
                t_mark!("Other apps may show only your name and avatar."),
            ),
            (
                t_mark!("Server rules"),
                t_mark!("Your server can limit rooms, uploads, calls and who sees you online."),
            ),
        ],
    },
];

/// The step one over; `None` past either end. The last Next is Done, which
/// dismisses the tour, as Skip does.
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
        if !settings::get(cx).matrix_intro_seen {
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
            .max_h((window.viewport_size().height - px(220.)).max(px(160.)))
            .min_h(
                fs(300.)
                    .to_pixels(window.rem_size())
                    .min((window.viewport_size().height - px(220.)).max(px(160.))),
            )
            .overflow_y_scroll()
            .gap(px(16.))
            .child(
                v_flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(56.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme.primary_container)
                            .child(icon(step.icon, px(28.)).color(theme.primary_on_container)),
                    )
                    .child(
                        div()
                            .text_xl()
                            .text_center()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::text(step.title)),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::text(step.lead)),
                    ),
            )
            .children(step.points.iter().map(|&(label, text)| {
                v_flex()
                    .flex_none()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::text(label)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::text(text)),
                    )
            }));
        let dots = h_flex()
            .gap(px(6.))
            .justify_center()
            .children((0..STEPS.len()).map(|i| {
                div()
                    .h(px(8.))
                    .w(px(if self.step == i { 22. } else { 8. }))
                    .rounded_full()
                    .bg(if self.step == i {
                        theme.primary
                    } else {
                        theme.surface_variant_line
                    })
            }));
        let mut modal = Modal::new("matrix-intro", diddy_i18n::text(TITLE))
            .width(px(sheet_width(
                f32::from(window.viewport_size().width),
                WIDTH,
            )))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(body)
            .child(dots);
        if !last {
            modal = modal.footer(
                Button::new("intro-skip", t!("Skip"))
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            );
        }
        if self.step > 0 {
            modal = modal.footer(
                Button::new("intro-back", t!("Back"))
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| this.go(false, cx))),
            );
        }
        let modal = modal.footer(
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
