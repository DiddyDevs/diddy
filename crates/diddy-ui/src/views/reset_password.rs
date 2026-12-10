//! The previous client's reset-password page (Lndr2501/diddy,
//! `pages/auth/reset-password/`), reached from "Forget Password?" (#57).
//!
//! Like there, the form asks for the account's email address and the new
//! password up front. The homeserver then mails a link; once the user has
//! opened it, "Continue" sets the password. Servers that manage accounts with
//! OAuth 2.0 get a link to their account page instead.

use diddy_core::{PasswordResetStart, check_new_password, normalize_reset_email};
use gpui::prelude::*;
use gpui::{Div, Entity, EventEmitter, Focusable as _, FontWeight, SharedString, Window, div, px};

use super::register::{BackToLogin, account_link};
use super::{auth, oauth};
use crate::components::{Button, InputEvent, TextInput, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// The previous client keeps other sessions signed in
/// (`mx.setPassword(authDict, newPassword, false)`).
const LOGOUT_DEVICES: bool = false;

enum Stage {
    Form,
    /// The mail is out; waiting for the user to open its link.
    EmailSent {
        email: String,
    },
    /// The server's issuer resets passwords on its own pages.
    AccountPage {
        url: Option<String>,
    },
    Done,
}

pub(super) struct ResetPasswordView {
    homeserver: Entity<TextInput>,
    email: Entity<TextInput>,
    password: Entity<TextInput>,
    confirmation: Entity<TextInput>,
    stage: Stage,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<BackToLogin> for ResetPasswordView {}

impl ResetPasswordView {
    pub fn new(homeserver: &str, email: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Homeserver, e.g. matrix.org")
                .default_value(homeserver.to_owned())
                .bare(true)
                .text_size(15.)
        });
        let email = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Email")
                .default_value(email.to_owned())
                .bare(true)
                .text_size(15.)
        });
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("New Password")
                .masked(true)
                .bare(true)
                .text_size(15.)
        });
        let confirmation = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Confirm Password")
                .masked(true)
                .bare(true)
                .text_size(15.)
        });

        let first = if email.read(cx).value().trim().is_empty() {
            &email
        } else {
            &password
        };
        window.focus(&first.focus_handle(cx), cx);

        for input in [&homeserver, &email, &password, &confirmation] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            })
            .detach();
        }

        Self {
            homeserver,
            email,
            password,
            confirmation,
            stage: Stage::Form,
            busy: false,
            error: None,
        }
    }

    /// Checks the form and has the homeserver send the mail (again).
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.stage, Stage::Form | Stage::EmailSent { .. }) {
            return;
        }
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        if homeserver.is_empty() {
            return self.show_error("Enter a homeserver.", cx);
        }
        let email = match normalize_reset_email(self.email.read(cx).value()) {
            Ok(email) => email,
            Err(error) => return self.show_error(error, cx),
        };
        if let Err(error) = check_new_password(
            self.password.read(cx).value(),
            self.confirmation.read(cx).value(),
        ) {
            return self.show_error(error, cx);
        }

        self.busy = true;
        self.error = None;
        cx.notify();
        let request = AppState::global(cx)
            .read(cx)
            .core()
            .request_password_reset(homeserver, email);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(PasswordResetStart::EmailSent { email }) => {
                        this.stage = Stage::EmailSent { email };
                    }
                    Ok(PasswordResetStart::AccountPage { url }) => {
                        this.stage = Stage::AccountPage { url };
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }

    /// "Continue" after opening the link: sets the new password.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.stage, Stage::EmailSent { .. }) {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let password = self.password.read(cx).value().to_owned();
        let finish = AppState::global(cx)
            .read(cx)
            .core()
            .finish_password_reset(password, LOGOUT_DEVICES);
        cx.spawn_in(window, async move |this, cx| {
            let result = finish.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.stage = Stage::Done;
                        // Nothing should keep the password once it is set.
                        for input in [&this.password, &this.confirmation] {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }

    /// Back to the form (to fix the address or the password) or to the
    /// login, dropping the reset in progress.
    fn leave(&mut self, back_to_login: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if matches!(self.stage, Stage::EmailSent { .. }) {
            let cancel = AppState::global(cx).read(cx).core().cancel_password_reset();
            cx.background_spawn(async move {
                if let Err(err) = cancel.await {
                    tracing::warn!("cancelling the password reset failed: {err:#}");
                }
            })
            .detach();
        }
        self.error = None;
        if back_to_login {
            cx.emit(BackToLogin);
        } else {
            self.stage = Stage::Form;
        }
        cx.notify();
    }

    fn show_error(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn render_form(&self, cx: &Context<Self>) -> Div {
        let server = oauth::server_label(self.homeserver.read(cx).value());
        v_flex()
            .gap(px(16.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(cx.theme().muted_foreground)
                    .child(format!(
                        "Homeserver {server} will send you an email to let you reset your password."
                    )),
            )
            .child(auth::field(
                "Email",
                auth::input_row(cx, self.email.clone(), None),
            ))
            .child(auth::field(
                "New Password",
                auth::input_row(cx, self.password.clone(), None),
            ))
            .child(auth::field(
                "Confirm Password",
                auth::input_row(cx, self.confirmation.clone(), None),
            ))
            .children(self.render_error(cx))
            .child(
                Button::new("reset-password", "Reset Password")
                    .primary()
                    .large()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
    }

    /// The previous client's "Verification Request Sent" dialog.
    fn render_email_sent(&self, email: &str, cx: &Context<Self>) -> Div {
        v_flex()
            .gap(px(16.))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Verification Request Sent"),
            )
            .child(format!(
                "Please check your email \"{email}\" and validate before continuing further."
            ))
            .children(self.render_error(cx))
            .child(
                Button::new("reset-password-continue", "Continue")
                    .primary()
                    .large()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.finish(window, cx))),
            )
            .child(
                Button::new("reset-password-resend", "Send Verification Email")
                    .secondary()
                    .large()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
            .child(
                account_link("reset-password-edit", "Change email or password", self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.leave(false, cx))),
            )
    }

    fn render_account_page(&self, url: Option<&str>, cx: &Context<Self>) -> Div {
        let message = if url.is_some() {
            "This server manages accounts on its own website. Reset your password there."
        } else {
            "This server manages accounts on its own website. Ask its administrator how to reset your password."
        };
        let mut content = v_flex().gap(px(16.)).child(message);
        if let Some(url) = url {
            let url = url.to_owned();
            content = content.child(
                Button::new("reset-password-account", "Open account website")
                    .primary()
                    .large()
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        content.child(
            account_link(
                "reset-password-other-server",
                "Use another homeserver",
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| this.leave(false, cx))),
        )
    }

    fn render_done(&self, cx: &Context<Self>) -> Div {
        v_flex()
            .gap(px(16.))
            .child("Password has been reset successfully. Please login with your new password.")
            .child(
                Button::new("reset-password-login", "Login")
                    .primary()
                    .large()
                    .on_click(cx.listener(|this, _, _, cx| this.leave(true, cx))),
            )
    }

    fn render_error(&self, cx: &Context<Self>) -> Option<Div> {
        self.error
            .clone()
            .map(|error| div().text_sm().text_color(cx.theme().danger).child(error))
    }
}

impl Render for ResetPasswordView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let connections = Button::new("connections", "Connections")
            .ghost()
            .pill()
            .before(icon(Icon::Link, px(16.)))
            .on_click(cx.listener(|_this, _, _, cx| {
                let core = AppState::global(cx).read(cx).core().clone();
                cx.spawn(async move |this, cx| {
                    let error = core.connection_profiles().await.err();
                    this.update(cx, |this, cx| {
                        if let Some(error) = error {
                            this.error = Some(format!("{error:#}").into());
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }));

        let editing = matches!(self.stage, Stage::Form);
        let mut content = v_flex().gap(px(44.));
        content = content.child(auth::field(
            "Homeserver",
            auth::input_row(cx, self.homeserver.clone(), None),
        ));
        let step = match &self.stage {
            Stage::Form => self.render_form(cx),
            Stage::EmailSent { email } => self.render_email_sent(email, cx),
            Stage::AccountPage { url } => self.render_account_page(url.as_deref(), cx),
            Stage::Done => self.render_done(cx),
        };
        let mut form = v_flex()
            .gap(px(20.))
            .child(auth::heading("Reset Password"))
            .child(step);
        if editing || matches!(self.stage, Stage::AccountPage { .. }) {
            form = form.child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .gap(px(4.))
                    .text_size(px(13.))
                    .child("Remember your password?")
                    .child(
                        account_link("reset-password-back", "Login", self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.leave(true, cx))),
                    ),
            );
        }
        content = content.child(form);

        auth::page(cx, connections.into_any_element(), content).id("reset-password")
    }
}
