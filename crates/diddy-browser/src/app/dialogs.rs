//! The questions asked over the rooms: the recovery key and signing out.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Window, div, px};

use super::Diddy;
use super::login::{input_row, problem_line};
use crate::components::{Alert, Button, Modal, v_flex};
use crate::rules::flow::Event;
use crate::theme::{ActiveTheme as _, font_size, fs};

impl Diddy {
    pub(super) fn dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.flow.session()?;
        if session.confirming {
            return Some(self.confirm_sign_out(cx));
        }
        let form = session.recovery.clone()?;
        let theme = cx.theme().clone();
        let close = cx.listener(|this, _, window: &mut Window, cx: &mut Context<Self>| {
            this.event(Event::RecoveryClosed, window, cx);
            this.inputs.recovery.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
        });
        let content = v_flex()
            .gap(px(12.))
            .child(
                div()
                    .text_size(fs(font_size::BODY))
                    .line_height(fs(19.))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!(
                        "The key you saved when you set up encryption. It verifies this session \
                         and brings back the keys to older messages."
                    )),
            )
            .child(input_row(
                cx,
                &self.inputs.recovery,
                None,
                form.problem.is_some(),
            ))
            .children(
                form.problem
                    .clone()
                    .map(|problem| problem_line(cx, problem)),
            );
        let close = std::rc::Rc::new(close);
        let cancel = close.clone();
        Some(
            Modal::new("recovery", diddy_i18n::t!("Recovery Key"))
                .width(px(440.))
                .on_close(move |event, window, cx| close(event, window, cx))
                .child(content)
                .footer(
                    Button::new("cancel-recovery", diddy_i18n::t!("Cancel"))
                        .secondary()
                        .disabled(form.busy)
                        .on_click(move |event, window, cx| cancel(event, window, cx)),
                )
                .footer(
                    Button::new("submit-recovery", diddy_i18n::t!("Unlock"))
                        .primary()
                        .loading(form.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_recovery(window, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    fn confirm_sign_out(&mut self, cx: &mut Context<Self>) -> AnyElement {
        Alert::new("sign-out", diddy_i18n::t!("Sign out?"))
            .text(diddy_i18n::t!(
                "To read older encrypted messages after signing in again you will need your \
                 recovery key."
            ))
            .button(
                Button::new("stay", diddy_i18n::t!("Cancel"))
                    .secondary()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.event(Event::SignOutCancelled, window, cx);
                    })),
            )
            .button(
                Button::new("leave", diddy_i18n::t!("Sign Out"))
                    .danger()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.event(Event::SignOutConfirmed, window, cx);
                    })),
            )
            .into_any_element()
    }
}
