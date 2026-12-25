//! The pages before one is signed in. On a phone those for a new account and for a forgotten
//! password slide over the sign-in, with an arrow and the swipe from the edge to go back.

use gpui::prelude::*;
use gpui::{AnyElement, BackGestureEvent, BackGesturePhase, Context, Window, div, px};
use web_time::Instant;

use super::DiddyRoot;
use crate::phone_model::slide;
use crate::theme::ActiveTheme as _;
use crate::views::phone;

impl DiddyRoot {
    pub(super) fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page = match (&self.register, &self.reset_password) {
            (Some(register), _) => Some(("register", register.clone().into_any_element())),
            (None, Some(reset)) => Some(("reset", reset.clone().into_any_element())),
            (None, None) => None,
        };
        if !crate::state::on_phone(cx) {
            return page.map_or_else(|| self.login.clone().into_any_element(), |(_, page)| page);
        }
        let open = page.iter().map(|(name, _)| (*name).to_owned()).collect();
        self.sign_in_nav.sync(open);
        let frame = self.sign_in_nav.frame(Instant::now(), cx.reduce_motion());
        if frame.moving {
            window.request_animation_frame();
        }
        if let Some(left) = frame.left {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |this, cx| {
                    if this.sign_in_nav.is_over(left) {
                        this.register = None;
                        this.reset_password = None;
                        cx.notify();
                    }
                })
                .ok();
            });
        }
        let (page_left, login_left) = slide(frame.openness);
        let login = (page.is_none() || frame.openness < 1.).then(|| {
            let left = if page.is_some() { login_left } else { 0. };
            phone::layer(left).child(self.login.clone())
        });
        let shade = (page.is_some() && frame.openness < 1.).then(|| {
            let shade = gpui::black().opacity(phone::SHADE * frame.openness);
            div().absolute().inset_0().bg(shade)
        });
        let back = phone::back_chevron(cx.listener(|this, _, window, cx| this.go_back(window, cx)));
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().window)
            .children(login)
            .children(shade)
            .children(page.map(|(_, page)| {
                phone::layer(page_left)
                    .occlude()
                    .when(frame.openness < 1., phone::edge)
                    .child(page)
                    .child(
                        div()
                            .absolute()
                            .top(phone::insets().top)
                            .left(px(phone::BAR_MARGIN))
                            .child(back),
                    )
            }))
            .child(phone::hear_back_gesture(cx.listener(
                |this, event: &BackGestureEvent, window, cx| {
                    this.swipe_sign_in(event, window, cx);
                },
            )))
            .into_any_element()
    }

    fn swipe_sign_in(
        &mut self,
        event: &BackGestureEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = self.register.is_some() || self.reset_password.is_some();
        if !page || phone::is_covered() {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        match event.phase {
            BackGesturePhase::Started | BackGesturePhase::Progressed => {
                self.sign_in_nav.swipe(event.progress, Instant::now());
            }
            BackGesturePhase::Cancelled => self.sign_in_nav.stay(Instant::now()),
            BackGesturePhase::Committed => self.leave_sign_in_page(window, cx),
        }
        cx.notify();
    }

    /// Back to the sign-in, unless the page waits for an answer that would be lost.
    pub(super) fn leave_sign_in_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let left = if let Some(register) = &self.register {
            register.update(cx, |register, cx| register.leave_page(window, cx))
        } else if let Some(reset) = &self.reset_password {
            reset.update(cx, |reset, cx| reset.leave_page(cx))
        } else {
            return;
        };
        if left {
            self.focus.focus(window, cx);
            self.sign_in_nav.leave(Instant::now());
        } else {
            self.sign_in_nav.stay(Instant::now());
        }
        cx.notify();
    }

    /// A page is done or was left with its own link.
    pub(super) fn back_to_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::state::on_phone(cx) {
            self.focus.focus(window, cx);
            self.sign_in_nav.leave(Instant::now());
        } else {
            self.register = None;
            self.reset_password = None;
            self.login.update(cx, |login, cx| login.focus(window, cx));
        }
        cx.notify();
    }
}
