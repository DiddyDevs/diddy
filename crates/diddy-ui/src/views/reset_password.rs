use diddy_core::{PasswordResetStart, check_new_password, normalize_reset_email};
use gpui::prelude::*;
use gpui::{AnyElement, Div, Entity, EventEmitter, Focusable as _, FontWeight, Window, div, px};

use super::auth::{self, Field, Problem, problem_at};
use super::login::{ServerMenu, ServerPicker};
use super::oauth;
use super::register::{BackToLogin, account_link};
use crate::components::focus;
use crate::components::{Button, IconButton, InputEvent, TextInput, icon, v_flex};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs};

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

impl Stage {
    fn shows_server(&self) -> bool {
        matches!(self, Self::Form)
    }
}

fn confirmed_password<'a>(password: &'a str, confirmation: &str) -> Result<&'a str, Problem> {
    check_new_password(password, confirmation).map_err(|error| {
        let field = if password.is_empty() {
            Field::Password
        } else {
            Field::Confirmation
        };
        Problem::new(field, error)
    })?;
    Ok(password)
}

fn stage_after_request(start: PasswordResetStart, submitted: [u64; 4], current: [u64; 4]) -> Stage {
    if submitted != current {
        return Stage::Form;
    }
    match start {
        PasswordResetStart::EmailSent { email } => Stage::EmailSent { email },
        PasswordResetStart::AccountPage { url } => Stage::AccountPage { url },
    }
}

pub(super) struct ResetPasswordView {
    homeserver: Entity<TextInput>,
    email: Entity<TextInput>,
    password: Entity<TextInput>,
    confirmation: Entity<TextInput>,
    stage: Stage,
    busy: bool,
    problem: Option<Problem>,
    server_menu: ServerMenu,
}

impl ServerPicker for ResetPasswordView {
    fn server_menu(&mut self) -> &mut ServerMenu {
        &mut self.server_menu
    }

    fn server_input(&self) -> &Entity<TextInput> {
        &self.homeserver
    }
}

impl EventEmitter<BackToLogin> for ResetPasswordView {}

impl ResetPasswordView {
    pub fn new(homeserver: &str, email: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Address)
                .placeholder(diddy_i18n::t!("Homeserver, e.g. matrix.org"))
                .default_value(homeserver.to_owned())
                .bare(true)
                .text_size(15.)
        });
        let email = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Email)
                .placeholder(diddy_i18n::t!("Email"))
                .default_value(email.to_owned())
                .bare(true)
                .text_size(15.)
        });
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::NewPassword)
                .placeholder(diddy_i18n::t!("New Password"))
                .masked(true)
                .bare(true)
                .text_size(15.)
        });
        let confirmation = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::NewPassword)
                .placeholder(diddy_i18n::t!("Password again"))
                .masked(true)
                .bare(true)
                .text_size(15.)
        });

        let first = if email.read(cx).value().trim().is_empty() {
            &email
        } else {
            &password
        };
        focus::offer(&first.focus_handle(cx), window, cx);

        for input in [&homeserver, &email, &password, &confirmation] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            })
            .detach();
        }

        // What was wrong is being fixed.
        for (input, field) in [
            (&homeserver, Field::Server),
            (&email, Field::Email),
            (&password, Field::Password),
            (&confirmation, Field::Confirmation),
        ] {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                if field == Field::Server {
                    this.server_menu.problem = None;
                }
                if problem_at(&this.problem, field).is_some() {
                    this.problem = None;
                }
                cx.notify();
            })
            .detach();
        }

        Self {
            server_menu: ServerMenu::default(),
            homeserver,
            email,
            password,
            confirmation,
            stage: Stage::Form,
            busy: false,
            problem: None,
        }
    }

    fn form_versions(&self, cx: &Context<Self>) -> [u64; 4] {
        [
            &self.homeserver,
            &self.email,
            &self.password,
            &self.confirmation,
        ]
        .map(|input| input.read(cx).content_version())
    }

    /// Checks the form and has the homeserver send the mail (again).
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.stage, Stage::Form | Stage::EmailSent { .. }) {
            return;
        }
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        if homeserver.is_empty() {
            let problem = Problem::new(Field::Server, diddy_i18n::t!("Enter a homeserver."));
            return self.show_problem(problem, window, cx);
        }
        let email = match normalize_reset_email(self.email.read(cx).value()) {
            Ok(email) => email,
            Err(error) => {
                return self.show_problem(Problem::new(Field::Email, error), window, cx);
            }
        };
        if let Err(problem) = confirmed_password(
            self.password.read(cx).value(),
            self.confirmation.read(cx).value(),
        ) {
            return self.show_problem(problem, window, cx);
        }

        let submitted = self.form_versions(cx);
        self.busy = true;
        self.problem = None;
        self.server_menu.problem = None;
        cx.notify();
        let server = oauth::server_label(&homeserver);
        let request = AppState::global(cx)
            .read(cx)
            .core()
            .request_password_reset(homeserver, email);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(start) => {
                        let sent = matches!(start, PasswordResetStart::EmailSent { .. });
                        this.stage = stage_after_request(start, submitted, this.form_versions(cx));
                        if sent && matches!(this.stage, Stage::Form) {
                            // The user edited the form while core was sending the link.
                            Self::cancel_reset(cx);
                        }
                    }
                    Err(error) => {
                        let problem = auth::request_problem(&format!("{error:#}"), &server);
                        this.show_problem(problem, window, cx);
                    }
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
        let password = match confirmed_password(
            self.password.read(cx).value(),
            self.confirmation.read(cx).value(),
        ) {
            Ok(password) => password.to_owned(),
            Err(problem) => {
                self.leave(false, cx);
                return self.show_problem(problem, window, cx);
            }
        };
        self.busy = true;
        self.problem = None;
        cx.notify();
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
                    Err(error) => {
                        this.problem = Some(Problem::new(Field::Form, format!("{error:#}")));
                    }
                }
                cx.notify();
            })
        })
        .detach();
    }

    /// Back to the sign-in; `false` while the server is busy with the password.
    pub(super) fn leave_page(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy {
            return false;
        }
        self.leave(true, cx);
        true
    }

    /// Back to the form (to fix the address or the password) or to the
    /// login, dropping the reset in progress.
    fn leave(&mut self, back_to_login: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if matches!(self.stage, Stage::EmailSent { .. }) {
            Self::cancel_reset(cx);
        }
        self.problem = None;
        if back_to_login {
            cx.emit(BackToLogin);
        } else {
            self.stage = Stage::Form;
        }
        cx.notify();
    }

    fn cancel_reset(cx: &mut Context<Self>) {
        let cancel = AppState::global(cx).read(cx).core().cancel_password_reset();
        crate::spawn_request(cx, async move {
            if let Err(err) = cancel.await {
                tracing::warn!("cancelling the password reset failed: {err:#}");
            }
        })
        .detach();
    }

    /// Says what is wrong at its field and puts the cursor there.
    fn show_problem(&mut self, problem: Problem, window: &mut Window, cx: &mut Context<Self>) {
        let field =
            self.server_menu
                .place_problem(problem, self.stage.shows_server(), &mut self.problem);
        let input = match field {
            Field::Server => Some(&self.homeserver),
            Field::Email => Some(&self.email),
            Field::Password => Some(&self.password),
            Field::Confirmation => Some(&self.confirmation),
            _ => None,
        };
        if let Some(input) = input {
            window.focus(&input.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn render_form(&self, cx: &Context<Self>) -> Div {
        let text_field = |label: &'static str,
                          input: &Entity<TextInput>,
                          field: Field,
                          trailing: Option<AnyElement>| {
            let problem = problem_at(&self.problem, field);
            let row = auth::input_row(cx, input.clone(), trailing, problem.is_some());
            auth::field(cx, label, row, problem)
        };
        let masked = self.password.read(cx).is_masked();
        let eye = IconButton::new(
            "reset-eye",
            if masked { Icon::EyeBlind } else { Icon::Eye },
            if masked {
                diddy_i18n::t!("Show password")
            } else {
                diddy_i18n::t!("Hide password")
            },
        )
        .on_click({
            let inputs = [self.password.clone(), self.confirmation.clone()];
            move |_, _, cx| {
                for input in &inputs {
                    input.update(cx, |input, cx| input.toggle_masked(cx));
                }
            }
        });
        v_flex()
            .gap(px(12.))
            .child(
                div()
                    .text_size(fs(13.))
                    .text_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(diddy_i18n::t!("Your server emails you a link to confirm.")),
            )
            .child(text_field(
                diddy_i18n::t!("Email"),
                &self.email,
                Field::Email,
                None,
            ))
            .child(text_field(
                diddy_i18n::t!("New Password"),
                &self.password,
                Field::Password,
                Some(eye.into_any_element()),
            ))
            .child(text_field(
                diddy_i18n::t!("Confirm Password"),
                &self.confirmation,
                Field::Confirmation,
                None,
            ))
            .children(self.render_error(cx))
            .child(
                Button::new("reset-password", diddy_i18n::t!("Reset Password"))
                    .primary()
                    .large()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
    }

    fn render_email_sent(&self, email: &str, cx: &Context<Self>) -> Div {
        v_flex()
            .gap(px(12.))
            .child(
                div()
                    .text_size(fs(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!("Verification Request Sent")),
            )
            .child(diddy_i18n::t!(
                "Open the verification email we sent to {{email}}, then continue.",
                email = email
            ))
            .children(self.render_error(cx))
            .child(
                Button::new("reset-password-continue", diddy_i18n::t!("Continue"))
                    .primary()
                    .large()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.finish(window, cx))),
            )
            .child(
                Button::new(
                    "reset-password-resend",
                    diddy_i18n::t!("Send Verification Email"),
                )
                .secondary()
                .large()
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
            .child(account_link(
                cx,
                "reset-password-edit",
                diddy_i18n::t!("Change email or password"),
                self.busy,
                cx.listener(|this, _, _, cx| this.leave(false, cx)),
            ))
    }

    fn render_account_page(&self, url: Option<&str>, cx: &Context<Self>) -> Div {
        let message = if url.is_some() {
            diddy_i18n::t!(
                "This server manages accounts on its own website. Reset your password there."
            )
        } else {
            diddy_i18n::t!(
                "This server manages accounts on its own website. Ask its administrator how to reset your password."
            )
        };
        let mut content = v_flex().gap(px(12.)).child(message);
        if let Some(url) = url {
            let url = url.to_owned();
            content = content.child(
                Button::new(
                    "reset-password-account",
                    diddy_i18n::t!("Open account website"),
                )
                .primary()
                .large()
                .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        content.child(account_link(
            cx,
            "reset-password-other-server",
            diddy_i18n::t!("Use another homeserver"),
            false,
            cx.listener(|this, _, _, cx| this.leave(false, cx)),
        ))
    }

    fn render_done(&self, cx: &Context<Self>) -> Div {
        v_flex()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .justify_center()
                    .child(icon(Icon::CheckTwice, px(32.)).color(cx.theme().success)),
            )
            .child(diddy_i18n::t!("Your new password is set. Sign in with it."))
            .child(
                Button::new("reset-password-login", diddy_i18n::t!("Log In"))
                    .primary()
                    .large()
                    .on_click(cx.listener(|this, _, _, cx| this.leave(true, cx))),
            )
    }

    fn render_error(&self, cx: &Context<Self>) -> Option<Div> {
        problem_at(&self.problem, Field::Form).map(|problem| auth::problem_line(cx, problem))
    }
}

impl Render for ResetPasswordView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.stage.shows_server();
        let mut content = v_flex().gap(px(16.));
        if editing {
            content = content.child(self.server_section(diddy_i18n::t!("Account on"), cx));
        }
        let step = match &self.stage {
            Stage::Form => self.render_form(cx),
            Stage::EmailSent { email } => self.render_email_sent(email, cx),
            Stage::AccountPage { url } => self.render_account_page(url.as_deref(), cx),
            Stage::Done => self.render_done(cx),
        };
        content = content.child(step);
        if editing || matches!(self.stage, Stage::AccountPage { .. }) {
            let back = account_link(
                cx,
                "reset-password-back",
                diddy_i18n::t!("Log In"),
                self.busy,
                cx.listener(|this, _, _, cx| this.leave(true, cx)),
            );
            content = content.child(auth::question(
                cx,
                diddy_i18n::t!("Remember your password?"),
                back,
            ));
        }

        auth::page(cx, diddy_i18n::t!("Reset Password"), content)
            .id("reset-password")
            .children(self.render_server_menu(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_verification_email_resend_shows_a_form_error() {
        let visible = Stage::EmailSent {
            email: "me@example.org".into(),
        }
        .shows_server();
        let mut menu = ServerMenu::default();
        let mut form = None;
        let problem = auth::request_problem("Could not connect to the homeserver.", "example.org");
        let message = problem.message.clone();
        assert_eq!(menu.place_problem(problem, visible, &mut form), Field::Form);
        assert_eq!(problem_at(&form, Field::Form), Some(message));
        assert!(menu.problem.is_none());
    }

    #[test]
    fn delayed_email_does_not_hide_password_edits() {
        let sent = || PasswordResetStart::EmailSent {
            email: "me@example.org".into(),
        };
        let submitted = [1, 1, 1, 1];
        assert!(matches!(
            stage_after_request(sent(), submitted, submitted),
            Stage::EmailSent { .. }
        ));
        for field in 0..4 {
            let mut edited = submitted;
            edited[field] += 1;
            assert!(matches!(
                stage_after_request(sent(), submitted, edited),
                Stage::Form
            ));
        }
    }

    #[test]
    fn continue_only_forwards_a_confirmed_password() {
        for (password, confirmation, field) in [
            ("edited", "original", Field::Confirmation),
            ("original", "edited", Field::Confirmation),
            ("", "original", Field::Password),
            ("original", "", Field::Confirmation),
            ("", "", Field::Password),
        ] {
            assert_eq!(
                confirmed_password(password, confirmation)
                    .unwrap_err()
                    .field,
                field
            );
        }
        assert_eq!(
            confirmed_password(" original ", " original "),
            Ok(" original ")
        );
    }
}
