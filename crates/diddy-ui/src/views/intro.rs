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

pub(super) const TITLE: &str = t_mark!("Getting started");

struct Step {
    icon: Option<Icon>,
    title: &'static str,
    lead: &'static str,
    points: &'static [(&'static str, &'static str)],
}

const STEPS: [Step; 3] = [
    Step {
        icon: None,
        title: super::auth::TAGLINE,
        lead: t_mark!("Diddy brings your Matrix chats and calls together."),
        points: &[
            (
                t_mark!("Already on Matrix?"),
                t_mark!(
                    "Sign in with your usual account. Your friends can keep using their favourite apps."
                ),
            ),
            (
                t_mark!("New to Matrix?"),
                t_mark!(
                    "Choose Create an account on the sign-in screen. Pick a server that accepts new accounts."
                ),
            ),
        ],
    },
    Step {
        icon: Some(Icon::Space),
        title: t_mark!("Find your people"),
        lead: t_mark!("Matrix connects people across different servers."),
        points: &[
            (
                t_mark!("Homeserver"),
                t_mark!("For @alex:example.org, choose example.org when signing in."),
            ),
            (
                t_mark!("Direct messages"),
                t_mark!("Start a conversation with a friend using their full Matrix ID."),
            ),
            (
                t_mark!("Rooms and spaces"),
                t_mark!("A room is a group chat. A space keeps related rooms together."),
            ),
        ],
    },
    Step {
        icon: Some(Icon::ShieldLock),
        title: t_mark!("Keep your chat history"),
        lead: t_mark!("You need the right keys to read encrypted messages."),
        points: &[
            (
                t_mark!("Adding a device?"),
                t_mark!(
                    "Keep a signed-in device nearby to verify this one and restore your chats."
                ),
            ),
            (
                t_mark!("Save your recovery key"),
                t_mark!(
                    "Keep it somewhere private. Without it or a verified device, you may lose access to older messages."
                ),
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
                    .child(if let Some(glyph) = step.icon {
                        div()
                            .flex_none()
                            .size(px(56.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme.primary_container)
                            .child(icon(glyph, px(28.)).color(theme.primary_on_container))
                            .into_any_element()
                    } else {
                        super::welcome::crew().into_any_element()
                    })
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
    fn the_tour_covers_both_ways_in_and_recovery() {
        assert_eq!(STEPS[0].title, super::super::auth::TAGLINE);
        assert!(
            STEPS[0]
                .points
                .iter()
                .any(|(_, text)| text.contains("Create an account"))
        );
        assert!(
            STEPS
                .last()
                .unwrap()
                .points
                .iter()
                .any(|(title, _)| title.contains("recovery key"))
        );
    }

    #[test]
    fn skipping_and_finishing_close_the_tour() {
        assert_eq!(destination(0, false), None);
        for i in 0..STEPS.len() - 1 {
            assert_eq!(destination(i, true), Some(i + 1));
            assert_eq!(destination(i + 1, false), Some(i));
        }
        assert_eq!(destination(STEPS.len() - 1, true), None);
    }
}
