use std::time::Duration;

use diddy_core::{
    EmailField, LoginOptions, OAuthLoginRequest, RegistrationAction, RegistrationCommand,
    RegistrationForm, RegistrationRequest, RegistrationStep, RegistrationVerification,
    UsernameAvailability, email_problem, normalize_registration_username,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, EventEmitter, Focusable as _, FontWeight,
    Role, SharedString, Stateful, Subscription, Task, Window, div, px,
};

use super::auth::{self, Field, Problem, problem_at};
use super::login::{ServerMenu, ServerPicker};
use super::oauth;
use crate::components::{
    Button, IconButton, InputEvent, Spinner, TextInput, focus, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::register_form_model::{
    FormInput, Stage, browser_notice, email_sent_message, email_to_send, form_problem,
    registration_stages,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs};

pub(super) struct BackToLogin;

impl oauth::BrowserView for RegisterView {
    fn browser_wait(&mut self) -> &mut oauth::BrowserWait {
        &mut self.browser_wait
    }
}

impl ServerPicker for RegisterView {
    fn server_menu(&mut self) -> &mut ServerMenu {
        &mut self.server_menu
    }

    fn server_input(&self) -> &Entity<TextInput> {
        &self.homeserver
    }
}

pub(super) struct RegisterView {
    server_menu: ServerMenu,
    availability: Option<UsernameAvailability>,
    name_lookup: Option<Task<()>>,
    homeserver: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    confirmation: Entity<TextInput>,
    token: Entity<TextInput>,
    /// "Email (Optional)" on the form, and the address of the email step.
    email: Entity<TextInput>,
    /// The terms checkbox.
    accepted_terms: bool,
    step: Option<RegistrationStep>,
    busy: bool,
    /// What the homeserver offers; `None` if it could not be asked, which
    /// shows the form.
    options: Option<LoginOptions>,
    /// What the form asks for besides the account details; `None` if the
    /// server could not be asked, which shows only those.
    form: Option<RegistrationForm>,
    /// The lookups are still running, so it is not known yet whether there is a
    /// form to fill in, or what is on it.
    checking: bool,
    /// The lookup for the homeserver as currently typed.
    discovery: Option<Task<()>>,
    /// The sign-up flows of that server.
    form_lookup: Option<Task<()>>,
    /// The browser is open for an OAuth sign-up and Diddy waits for it.
    browser_wait: oauth::BrowserWait,
    _window_activation: Subscription,
    problem: Option<Problem>,
}

impl EventEmitter<BackToLogin> for RegisterView {}

impl RegisterView {
    pub fn new(homeserver: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The sign-in inputs sit in the grey rows of [`auth`].
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Address)
                .placeholder(diddy_i18n::t!("Homeserver, e.g. matrix.org"))
                .default_value(homeserver.to_owned())
                .bare(true)
                .text_size(15.)
        });
        let username = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Username)
                .placeholder(diddy_i18n::t!("Username"))
                .bare(true)
                .text_size(15.)
        });
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::NewPassword)
                .placeholder(diddy_i18n::t!("Password"))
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
        let token = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Registration Token"))
                .masked(true)
                .bare(true)
                .text_size(15.)
        });

        let email = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Email)
                .placeholder(diddy_i18n::t!("Email"))
                .bare(true)
                .text_size(15.)
        });

        focus::offer(&username.focus_handle(cx), window, cx);

        for input in [&homeserver, &username, &password, &confirmation] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.start(window, cx);
                }
            })
            .detach();
        }
        cx.subscribe_in(&token, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                if this.step.is_none() {
                    this.start(window, cx);
                } else {
                    this.submit_token(window, cx);
                }
            }
        })
        .detach();
        cx.subscribe_in(&email, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                if this.step.is_none() {
                    this.start(window, cx);
                } else {
                    this.submit_email(window, cx);
                }
            }
        })
        .detach();
        cx.subscribe(&homeserver, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                // A browser sign-up for the previous server is moot.
                if this.browser_wait.is_waiting() {
                    oauth::cancel(cx);
                }
                this.problem = None;
                this.discover(oauth::DISCOVERY_DELAY, cx);
            }
        })
        .detach();

        // What was wrong is being fixed.
        for (input, field) in [
            (&username, Field::Username),
            (&password, Field::Password),
            (&confirmation, Field::Confirmation),
            (&token, Field::Token),
            (&email, Field::Email),
        ] {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && problem_at(&this.problem, field).is_some()
                {
                    this.problem = None;
                    cx.notify();
                }
            })
            .detach();
        }

        cx.subscribe(&username, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.lookup_username(cx);
            }
        })
        .detach();

        let mut this = Self {
            server_menu: ServerMenu::default(),
            availability: None,
            name_lookup: None,
            homeserver,
            username,
            password,
            confirmation,
            token,
            email,
            accepted_terms: false,
            step: None,
            busy: false,
            options: None,
            form: None,
            checking: true,
            discovery: None,
            form_lookup: None,
            browser_wait: oauth::BrowserWait::default(),
            _window_activation: oauth::watch_window(window, cx),
            problem: None,
        };
        this.discover(Duration::ZERO, cx);
        this
    }

    /// Asks the homeserver (after `delay`) whether accounts are made in the
    /// browser, in which case there is no form to fill in.
    fn discover(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.name_lookup = None;
        self.form_lookup = None;
        self.availability = None;
        self.options = None;
        self.form = None;
        self.checking = true;
        self.server_menu.problem = None;
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        self.discovery = Some(oauth::discover(
            homeserver,
            delay,
            cx,
            |this, options, cx| {
                if let Err(error) = &options {
                    let server = oauth::server_label(this.homeserver.read(cx).value());
                    this.server_menu.problem = Some(auth::request_problem(error, &server).message);
                }
                this.options = options.ok();
                if this.browser_only().is_some() {
                    this.checking = false;
                } else {
                    this.fetch_form(cx);
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// Asks which fields the server's sign-up needs (a token, terms), so they
    /// are on the form instead of coming up as steps after it.
    fn fetch_form(&mut self, cx: &mut Context<Self>) {
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        let core = AppState::global(cx).read(cx).core().clone();
        self.form_lookup = Some(cx.spawn(async move |this, cx| {
            let form = core.registration_form(homeserver).await.ok().flatten();
            this.update(cx, |this, cx| {
                this.form = form;
                this.checking = false;
                this.lookup_username(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Replacing the task cancels a stale result on either field changing.
    fn lookup_username(&mut self, cx: &mut Context<Self>) {
        self.name_lookup = None;
        self.availability = None;
        cx.notify();
        if self.checking || self.browser_only().is_some() || self.step.is_some() {
            return;
        }
        let server = self.homeserver.read(cx).value().trim().to_owned();
        let Ok(name) = normalize_registration_username(self.username.read(cx).value()) else {
            return;
        };
        if server.is_empty() {
            return;
        }
        let core = AppState::global(cx).read(cx).core().clone();
        self.name_lookup = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(oauth::DISCOVERY_DELAY).await;
            let availability = core
                .username_availability(server, name)
                .await
                .ok()
                .flatten();
            this.update(cx, |this, cx| {
                this.availability = availability;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Set while the first step should send people to the browser.
    fn browser_only(&self) -> Option<&LoginOptions> {
        self.options
            .as_ref()
            .filter(|options| self.step.is_none() && options.registers_in_browser())
    }

    /// Signs up through the OAuth login: the issuer shows its own sign-up form.
    fn create_in_browser(&mut self, cx: &mut Context<Self>) {
        if self.busy || !self.browser_wait.begin() {
            return;
        }
        self.problem = None;
        self.server_menu.problem = None;
        cx.notify();
        oauth::start(
            OAuthLoginRequest {
                homeserver: self.homeserver.read(cx).value().trim().to_owned(),
                create_account: true,
            },
            cx,
            |this, result, cx| {
                // Success switches the app to the signed-in view; cancelling
                // just returns to this step.
                if let Err(err) = result {
                    let server = oauth::server_label(this.homeserver.read(cx).value());
                    let problem = auth::request_problem(&format!("{err:#}"), &server);
                    this.server_menu.place_problem(
                        problem,
                        shows_server(this.step.as_ref()),
                        &mut this.problem,
                    );
                }
            },
        );
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.checking || self.step.is_some() {
            return;
        }
        // Enter on a server without a form of ours.
        if let Some(options) = self.browser_only() {
            if options.oauth_registration {
                self.create_in_browser(cx);
            }
            return;
        }
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        let password = self.password.read(cx).value();
        let token = self.token.read(cx).value();
        let email = self.email.read(cx).value();
        let form = self.form.clone().unwrap_or_default();
        let username = match normalize_registration_username(self.username.read(cx).value()) {
            Ok(username) => username,
            Err(error) => {
                let problem = Problem::new(Field::Username, error.to_string());
                return self.show_problem(problem, window, cx);
            }
        };
        let input = FormInput {
            homeserver: &homeserver,
            password,
            confirmation: self.confirmation.read(cx).value(),
            token,
            email,
            accepted_terms: self.accepted_terms,
        };
        if let Some((field, message)) = form_problem(&form, &input) {
            return self.show_problem(Problem::new(field, message), window, cx);
        }
        let request = RegistrationRequest {
            homeserver,
            username,
            password: password.to_string(),
            token: form.token.then(|| token.trim().to_owned()),
            accept_terms: !form.terms.is_empty() && self.accepted_terms,
            email: email_to_send(&form, email),
        };
        self.send(RegistrationCommand::Start(request), window, cx);
    }

    fn submit_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.step, Some(RegistrationStep::Token)) {
            return;
        }
        let token = self.token.read(cx).value().trim().to_owned();
        if token.is_empty() {
            let problem = Problem::new(
                Field::Token,
                diddy_i18n::t!("Enter the registration token."),
            );
            return self.show_problem(problem, window, cx);
        }
        self.send(
            RegistrationCommand::Submit(RegistrationAction::Token(token)),
            window,
            cx,
        );
    }

    /// "Send Verification Email" of the email step.
    fn submit_email(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.step, Some(RegistrationStep::EmailAddress { .. })) {
            return;
        }
        let address = self.email.read(cx).value().trim().to_owned();
        if let Some(problem) = email_problem(&address) {
            return self.show_problem(Problem::new(Field::Email, problem), window, cx);
        }
        self.send(
            RegistrationCommand::Submit(RegistrationAction::Email(address)),
            window,
            cx,
        );
    }

    fn send(&mut self, command: RegistrationCommand, window: &Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.problem = None;
        cx.notify();

        let server = oauth::server_label(self.homeserver.read(cx).value());
        let registration = AppState::global(cx).read(cx).core().register(command);
        cx.spawn_in(window, async move |this, cx| {
            let result = registration.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(progress) => {
                        if let RegistrationStep::EmailAddress { address } = &progress.step {
                            if let Some(address) = address.clone() {
                                this.email
                                    .update(cx, |input, cx| input.set_value(address, window, cx));
                            }
                            window.focus(&this.email.focus_handle(cx), cx);
                        }
                        if matches!(progress.step, RegistrationStep::Token) {
                            window.focus(&this.token.focus_handle(cx), cx);
                        } else {
                            this.token
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        let field = step_field(&progress.step);
                        this.step = Some(progress.step);
                        this.problem = progress.error.map(|error| Problem::new(field, error));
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

    /// Says what is wrong at its field and puts the cursor there.
    fn show_problem(&mut self, problem: Problem, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.server_menu.place_problem(
            problem,
            shows_server(self.step.as_ref()),
            &mut self.problem,
        );
        let input = match field {
            Field::Server => Some(&self.homeserver),
            Field::Username => Some(&self.username),
            Field::Password => Some(&self.password),
            Field::Confirmation => Some(&self.confirmation),
            Field::Token => Some(&self.token),
            Field::Email => Some(&self.email),
            Field::Terms | Field::Form => None,
        };
        if let Some(input) = input {
            window.focus(&input.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// Back to the sign-in; `false` while the server is busy with the account.
    pub(super) fn leave_page(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.busy {
            return false;
        }
        if self.browser_wait.is_waiting() {
            self.browser_wait.ended();
            oauth::cancel(cx);
        }
        self.leave_step(true, window, cx);
        true
    }

    fn leave_step(&mut self, back_to_login: bool, window: &Window, cx: &mut Context<Self>) {
        if self.busy || self.browser_wait.is_waiting() {
            return;
        }
        self.busy = true;
        cx.notify();
        let cancel = AppState::global(cx).read(cx).core().cancel_registration();
        cx.spawn_in(window, async move |this, cx| {
            let result = cancel.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) if back_to_login => cx.emit(BackToLogin),
                    Ok(()) => {
                        this.step = None;
                        this.problem = None;
                        this.token
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        window.focus(&this.username.focus_handle(cx), cx);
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

    fn render_step(&self, cx: &Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut content = v_flex().gap_3();
        match &self.step {
            None => {
                content = match self.browser_only() {
                    // Asking for a username and password before we know the
                    // server wants them would be wasted typing.
                    _ if self.checking => content.child(
                        h_flex()
                            .justify_center()
                            .gap(px(8.))
                            .py(px(16.))
                            .text_sm()
                            .text_color(muted)
                            .child(Spinner::new().size(px(16.)))
                            .child(diddy_i18n::t!("Checking the server…")),
                    ),
                    Some(options) => content.child(self.render_browser_signup(
                        options.account_url.as_deref(),
                        options.oauth_registration,
                        cx,
                    )),
                    None => content.child(self.render_form(cx)),
                };
            }
            Some(RegistrationStep::Token) => {
                let problem = problem_at(&self.problem, Field::Token);
                let input = auth::input_row(cx, self.token.clone(), None, problem.is_some());
                content = content
                    .child(diddy_i18n::t!("This server requires a registration token."))
                    .child(auth::field(
                        cx,
                        diddy_i18n::t!("Registration Token"),
                        input,
                        problem,
                    ));
            }
            Some(RegistrationStep::Terms { policies }) => {
                content = content
                    .child(diddy_i18n::t!(
                        "Review and accept the server’s policies to continue."
                    ))
                    .children(policies.iter().enumerate().map(|(index, policy)| {
                        browser_link(
                            cx,
                            ("registration-policy", index),
                            policy.name.clone(),
                            &policy.url,
                            self.busy,
                        )
                    }));
            }
            Some(RegistrationStep::Fallback { url, verification }) => {
                let message = match verification {
                    RegistrationVerification::Captcha => {
                        diddy_i18n::t!("Complete the CAPTCHA in your browser, then return here.")
                    }
                    RegistrationVerification::Email => {
                        diddy_i18n::t!(
                            "Verify your email address in your browser, then return here."
                        )
                    }
                };
                content = content.child(message).child(browser_link(
                    cx,
                    "registration-fallback",
                    diddy_i18n::t!("Open verification in browser"),
                    url,
                    self.busy,
                ));
            }
            Some(RegistrationStep::EmailAddress { .. }) => {
                let problem = problem_at(&self.problem, Field::Email);
                if problem.is_none() {
                    content = content.child(diddy_i18n::t!(
                        "Enter your email address, so we can send you the verification email."
                    ));
                }
                let input = auth::input_row(cx, self.email.clone(), None, problem.is_some());
                content = content.child(auth::field(cx, diddy_i18n::t!("Email"), input, problem));
            }
            Some(RegistrationStep::EmailSent { address }) => {
                content = content
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(diddy_i18n::t!("Verification Request Sent")),
                    )
                    .child(email_sent_message(address));
            }
            Some(RegistrationStep::BrowserSignup { url, can_create }) => {
                content =
                    content.child(self.render_browser_signup(url.as_deref(), *can_create, cx));
            }
            Some(RegistrationStep::Done) => {}
        }

        content
            .children(
                problem_at(&self.problem, Field::Form)
                    .map(|problem| auth::problem_line(cx, problem)),
            )
            .children(self.render_continue(cx))
            .children(self.render_resend(cx))
            .children(self.render_back(cx))
    }

    /// "Step 2 of 3: CAPTCHA" with a bar per stage, when there are several.
    fn render_stages(&self, cx: &Context<Self>) -> Option<Div> {
        let form = self.form.as_ref()?;
        if self.checking || self.browser_only().is_some() {
            return None;
        }
        let stages = registration_stages(form, !self.email.read(cx).value().trim().is_empty());
        if stages.len() < 2 {
            return None;
        }
        let current = stage_of(self.step.as_ref());
        let index = stages
            .iter()
            .position(|stage| *stage == current)
            .unwrap_or(0);
        let theme = cx.theme();
        Some(
            v_flex()
                .gap(px(6.))
                .child(h_flex().gap(px(4.)).children((0..stages.len()).map(|i| {
                    div().flex_1().h(px(4.)).rounded_full().bg(if i <= index {
                        theme.primary
                    } else {
                        theme.surface_variant_line
                    })
                })))
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!(
                            "Step {{step}} of {{total}}: {{name}}",
                            step = index + 1,
                            total = stages.len(),
                            name = stages[index].label()
                        )),
                ),
        )
    }

    /// Sends the verification mail again, for a mail that did not arrive.
    fn render_resend(&self, cx: &Context<Self>) -> Option<Button> {
        let Some(RegistrationStep::EmailSent { address }) = &self.step else {
            return None;
        };
        let address = address.clone();
        Some(
            Button::new(
                "register-email-resend",
                diddy_i18n::t!("Resend Verification Email"),
            )
            .ghost()
            .large()
            .disabled(self.busy)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.send(
                    RegistrationCommand::Submit(RegistrationAction::Email(address.clone())),
                    window,
                    cx,
                );
            })),
        )
    }

    /// From a later step back to the form, which starts over with the
    /// server's flow.
    fn render_back(&self, cx: &Context<Self>) -> Option<Button> {
        matches!(
            self.step,
            Some(
                RegistrationStep::Token
                    | RegistrationStep::Terms { .. }
                    | RegistrationStep::Fallback { .. }
                    | RegistrationStep::EmailAddress { .. }
                    | RegistrationStep::EmailSent { .. }
            )
        )
        .then(|| {
            Button::new("register-back", diddy_i18n::t!("Back"))
                .ghost()
                .large()
                .disabled(self.busy || self.browser_wait.is_waiting())
                .on_click(cx.listener(|this, _, window, cx| this.leave_step(false, window, cx)))
        })
    }

    fn render_form(&self, cx: &Context<Self>) -> Div {
        let form = self.form.clone().unwrap_or_default();
        let theme = cx.theme();
        let (muted, success) = (theme.muted_foreground, theme.success);
        let hint = |text: &'static str| {
            div()
                .text_size(fs(12.))
                .line_height(fs(16.))
                .text_color(muted)
                .child(text)
        };
        let text_field = |label: &'static str,
                          input: &Entity<TextInput>,
                          field: Field,
                          trailing: Option<AnyElement>| {
            let problem = problem_at(&self.problem, field);
            let row = auth::input_row(cx, input.clone(), trailing, problem.is_some());
            auth::field(cx, label, row, problem)
        };

        let taken = self
            .availability
            .filter(|status| *status != UsernameAvailability::Free);
        let username_problem = problem_at(&self.problem, Field::Username)
            .or_else(|| taken.map(|status| status.message().into()));
        let username = auth::field(
            cx,
            diddy_i18n::t!("Username"),
            auth::input_row(cx, self.username.clone(), None, username_problem.is_some()),
            username_problem.clone(),
        )
        .children(match (&username_problem, self.availability) {
            (None, Some(status)) => Some(
                div()
                    .text_size(fs(12.))
                    .text_color(success)
                    .child(status.message()),
            ),
            (None, None) => Some(hint(diddy_i18n::t!("Letters a–z, digits and . _ = / + -"))),
            (Some(_), _) => None,
        });

        let masked = self.password.read(cx).is_masked();
        let eye = IconButton::new(
            "register-eye",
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
        let password = text_field(
            diddy_i18n::t!("Password"),
            &self.password,
            Field::Password,
            Some(eye.into_any_element()),
        )
        .child(hint(diddy_i18n::t!(
            "A long password you use nowhere else. Your server may have its own rules."
        )));

        let mut content = v_flex()
            .gap_3()
            .child(username)
            .child(password)
            .child(text_field(
                diddy_i18n::t!("Confirm Password"),
                &self.confirmation,
                Field::Confirmation,
                None,
            ));
        if form.token {
            content = content.child(text_field(
                diddy_i18n::t!("Registration Token"),
                &self.token,
                Field::Token,
                None,
            ));
        }
        if form.email != EmailField::None {
            content = content.child(text_field(
                form.email.label(),
                &self.email,
                Field::Email,
                None,
            ));
        }
        if !form.terms.is_empty() {
            content = content.child(self.render_terms(&form, cx));
        }
        content.children(browser_notice(&form).map(hint))
    }

    /// "I accept server Terms and Conditions", with a link to each policy.
    fn render_terms(&self, form: &RegistrationForm, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let checked = self.accepted_terms;
        let boxed = div()
            .flex_none()
            .size(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_2()
            .border_color(if checked { theme.primary } else { theme.border })
            .when(checked, |el| {
                el.bg(theme.primary)
                    .child(icon(Icon::Check, px(14.)).color(theme.primary_foreground))
            });
        let row = h_flex()
            .id("registration-terms")
            .role(Role::CheckBox)
            .gap_2()
            .min_h(px(28.))
            .rounded(px(6.))
            .child(boxed)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(diddy_i18n::t!("I accept server Terms and Conditions")),
            );
        let row = if self.busy {
            row
        } else {
            focus::control(row, theme)
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.accepted_terms = !this.accepted_terms;
                    this.problem = None;
                    cx.notify();
                }))
        };
        v_flex()
            .gap_1()
            .child(row)
            .child(h_flex().flex_wrap().gap_x_3().pl(px(28.)).children(
                form.terms.iter().enumerate().map(|(index, policy)| {
                    browser_link(
                        cx,
                        ("registration-policy", index),
                        policy.name.clone(),
                        &policy.url,
                        self.busy,
                    )
                }),
            ))
            .children(
                problem_at(&self.problem, Field::Terms)
                    .map(|problem| auth::problem_line(cx, problem)),
            )
    }

    /// Signing up on the server's pages: through Diddy where the issuer can
    /// send people back (`can_create`), else only a link to its website.
    fn render_browser_signup(
        &self,
        account_url: Option<&str>,
        can_create: bool,
        cx: &Context<Self>,
    ) -> Div {
        let message = if can_create || account_url.is_some() {
            diddy_i18n::t!("This server requires signing up in the browser.")
        } else {
            diddy_i18n::t!(
                "This server does not allow signing up from Diddy. Ask its administrator for an account."
            )
        };
        let mut content = v_flex().gap_3().child(message);
        if self.browser_wait.is_waiting() {
            content = content.child(oauth::waiting(
                &self.browser_wait,
                "browser-signup-reopen",
                "browser-signup-cancel",
                cx.theme().muted_foreground,
                cx,
            ));
        } else if can_create {
            content = content.child(
                Button::new(
                    "browser-signup-create",
                    diddy_i18n::t!("Create account in browser"),
                )
                .primary()
                .large()
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, _, cx| this.create_in_browser(cx))),
            );
        }
        content.children(account_url.map(|url| {
            browser_link(
                cx,
                "browser-signup",
                diddy_i18n::t!("Open account website"),
                url,
                self.busy || self.browser_wait.is_waiting(),
            )
        }))
    }

    fn render_continue(&self, cx: &Context<Self>) -> Option<Button> {
        let button = match &self.step {
            None if self.checking || self.browser_only().is_some() => return None,
            None => Button::new("register", diddy_i18n::t!("Create Account"))
                .large()
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            Some(RegistrationStep::Token) => {
                Button::new("register-token", diddy_i18n::t!("Continue"))
                    .on_click(cx.listener(|this, _, window, cx| this.submit_token(window, cx)))
            }
            Some(RegistrationStep::Terms { .. }) => Button::new(
                "register-terms",
                diddy_i18n::t!("I accept server Terms and Conditions"),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.send(
                    RegistrationCommand::Submit(RegistrationAction::AcceptTerms),
                    window,
                    cx,
                );
            })),
            Some(
                step @ (RegistrationStep::Fallback { .. } | RegistrationStep::EmailSent { .. }),
            ) => {
                let id = if matches!(step, RegistrationStep::Fallback { .. }) {
                    "register-fallback"
                } else {
                    "register-email-continue"
                };
                Button::new(id, diddy_i18n::t!("Continue")).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.send(
                            RegistrationCommand::Submit(RegistrationAction::Continue),
                            window,
                            cx,
                        );
                    },
                ))
            }
            Some(RegistrationStep::EmailAddress { .. }) => Button::new(
                "register-email-send",
                diddy_i18n::t!("Send Verification Email"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.submit_email(window, cx))),
            Some(RegistrationStep::BrowserSignup { .. } | RegistrationStep::Done) => return None,
        };
        Some(button.primary().large().loading(self.busy))
    }
}

fn shows_server(step: Option<&RegistrationStep>) -> bool {
    step.is_none()
}

impl Render for RegisterView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut content = v_flex().gap(px(16.));
        if shows_server(self.step.as_ref()) {
            content = content.child(self.server_section(diddy_i18n::t!("Your account on"), cx));
        }
        content = content.children(self.render_stages(cx));
        content = content.child(self.render_step(cx));
        let back = auth::text_link(
            cx,
            "back-to-login",
            diddy_i18n::t!("Log In"),
            self.busy || self.browser_wait.is_waiting(),
            cx.listener(|this, _, window, cx| this.leave_step(true, window, cx)),
        );
        content = content.child(auth::question(
            cx,
            diddy_i18n::t!("Already have an account?"),
            back,
        ));

        auth::page(cx, diddy_i18n::t!("Create your account"), content)
            .id("registration")
            .children(self.render_server_menu(cx))
    }
}

/// An underlined link that reads like the form around it.
pub(super) fn account_link(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    auth::text_link(cx, id, label, disabled, on_click)
        .role(Role::Link)
        .self_center()
}

fn browser_link(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    url: &str,
    disabled: bool,
) -> Stateful<Div> {
    let url = url.to_owned();
    auth::text_link(cx, id, label, disabled, move |_, _, cx| cx.open_url(&url)).role(Role::Link)
}

/// The stage a later step of the sign-up belongs to.
fn stage_of(step: Option<&RegistrationStep>) -> Stage {
    match step {
        Some(RegistrationStep::Fallback {
            verification: RegistrationVerification::Captcha,
            ..
        }) => Stage::Captcha,
        Some(
            RegistrationStep::Fallback {
                verification: RegistrationVerification::Email,
                ..
            }
            | RegistrationStep::EmailAddress { .. }
            | RegistrationStep::EmailSent { .. },
        ) => Stage::Email,
        _ => Stage::Account,
    }
}

/// Where the server's complaint about a step belongs.
fn step_field(step: &RegistrationStep) -> Field {
    match step {
        RegistrationStep::Token => Field::Token,
        RegistrationStep::EmailAddress { .. } => Field::Email,
        _ => Field::Form,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_signup_failure_uses_the_initial_server_field() {
        let mut menu = ServerMenu::default();
        let mut form = None;
        let problem = auth::request_problem("Could not connect to the homeserver.", "example.org");
        let message = problem.message.clone();
        menu.place_problem(problem, shows_server(None), &mut form);
        assert_eq!(menu.problem, Some(message));
        assert!(form.is_none());
    }

    #[test]
    fn offline_token_submission_shows_a_form_error() {
        let visible = shows_server(Some(&RegistrationStep::Token));
        let mut menu = ServerMenu::default();
        let mut form = None;
        let problem = auth::request_problem("Could not connect to the homeserver.", "example.org");
        let message = problem.message.clone();
        assert_eq!(menu.place_problem(problem, visible, &mut form), Field::Form);
        assert_eq!(problem_at(&form, Field::Form), Some(message));
        assert!(menu.problem.is_none());
    }
}
