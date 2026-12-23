use std::time::Duration;

use diddy_core::{
    EmailField, LoginOptions, OAuthLoginRequest, RegistrationAction, RegistrationCommand,
    RegistrationForm, RegistrationRequest, RegistrationStep, RegistrationVerification,
    UsernameAvailability, email_problem, normalize_registration_username,
};
use gpui::prelude::*;
use gpui::{
    Div, ElementId, Entity, EventEmitter, Focusable as _, FontWeight, Role, SharedString, Stateful,
    Task, Window, div, px,
};

use super::login::{ServerMenu, ServerPicker};
use super::{auth, oauth};
use crate::components::{Button, InputEvent, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::register_form_model::{
    FormInput, browser_notice, email_sent_message, email_to_send, form_problem,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs};

pub(super) struct BackToLogin;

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
    waiting_for_browser: bool,
    error: Option<SharedString>,
}

impl EventEmitter<BackToLogin> for RegisterView {}

impl RegisterView {
    pub fn new(homeserver: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The sign-in inputs sit in the grey rows of [`auth`].
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Homeserver, e.g. matrix.org"))
                .default_value(homeserver.to_owned())
                .bare(true)
                .text_size(15.)
        });
        let username = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Username"))
                .bare(true)
                .text_size(15.)
        });
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Password"))
                .masked(true)
                .bare(true)
                .text_size(15.)
        });
        let confirmation = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(diddy_i18n::t!("Confirm Password"))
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
                .placeholder(diddy_i18n::t!("Email"))
                .bare(true)
                .text_size(15.)
        });

        window.focus(&username.focus_handle(cx), cx);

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
                if this.waiting_for_browser {
                    oauth::cancel(cx);
                }
                this.discover(oauth::DISCOVERY_DELAY, cx);
            }
        })
        .detach();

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
            waiting_for_browser: false,
            error: None,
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
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        self.discovery = Some(oauth::discover(
            homeserver,
            delay,
            cx,
            |this, options, cx| {
                this.options = options;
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
        if self.busy || self.waiting_for_browser {
            return;
        }
        self.waiting_for_browser = true;
        self.error = None;
        cx.notify();
        oauth::start(
            OAuthLoginRequest {
                homeserver: self.homeserver.read(cx).value().trim().to_owned(),
                create_account: true,
            },
            cx,
            |this, result, cx| {
                this.waiting_for_browser = false;
                // Success switches the app to the signed-in view; cancelling
                // just returns to this step.
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}").into());
                }
                cx.notify();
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
            Err(error) => return self.show_error(error.to_string(), cx),
        };
        let input = FormInput {
            homeserver: &homeserver,
            password,
            confirmation: self.confirmation.read(cx).value(),
            token,
            email,
            accepted_terms: self.accepted_terms,
        };
        if let Some(problem) = form_problem(&form, &input) {
            return self.show_error(problem, cx);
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
            return self.show_error(diddy_i18n::t!("Enter the registration token."), cx);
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
            return self.show_error(problem, cx);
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
        self.error = None;
        cx.notify();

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
                        this.step = Some(progress.step);
                        this.error = progress.error.map(Into::into);
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn show_error(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn leave_step(&mut self, back_to_login: bool, window: &Window, cx: &mut Context<Self>) {
        if self.busy || self.waiting_for_browser {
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
                        this.error = None;
                        this.token
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        window.focus(&this.username.focus_handle(cx), cx);
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn render_step(&self, cx: &Context<Self>) -> Div {
        let mut content = v_flex().gap_3();
        match &self.step {
            None => {
                content = match self.browser_only() {
                    // Asking for a username and password before we know the
                    // server wants them would be wasted typing.
                    _ if self.checking => content.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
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
                content = content
                    .child(diddy_i18n::t!("This server requires a registration token."))
                    .child(auth::field(
                        diddy_i18n::t!("Registration Token"),
                        auth::input_row(cx, self.token.clone(), None),
                    ));
            }
            Some(RegistrationStep::Terms { policies }) => {
                content = content
                    .child(diddy_i18n::t!(
                        "Review and accept the server’s policies to continue."
                    ))
                    .children(policies.iter().enumerate().map(|(index, policy)| {
                        browser_link(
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
                    "registration-fallback",
                    diddy_i18n::t!("Open verification in browser"),
                    url,
                    self.busy,
                ));
            }
            Some(RegistrationStep::EmailAddress { .. }) => {
                if self.error.is_none() {
                    content = content.child(diddy_i18n::t!(
                        "Please provide email to send verification request."
                    ));
                }
                content = content.child(auth::field(
                    diddy_i18n::t!("Email"),
                    auth::input_row(cx, self.email.clone(), None),
                ));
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
                self.error
                    .clone()
                    .map(|error| div().text_sm().text_color(cx.theme().danger).child(error)),
            )
            .children(self.render_continue(cx))
            .children(self.render_resend(cx))
            .children(self.render_back(cx))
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
                .disabled(self.busy || self.waiting_for_browser)
                .on_click(cx.listener(|this, _, window, cx| this.leave_step(false, window, cx)))
        })
    }

    fn render_form(&self, cx: &Context<Self>) -> Div {
        let form = self.form.clone().unwrap_or_default();
        let theme = cx.theme();
        let mut content = v_flex()
            .gap_3()
            .child(auth::field(
                diddy_i18n::t!("Username"),
                auth::input_row(cx, self.username.clone(), None),
            ))
            .children(self.availability.map(|status| {
                let color = if status == UsernameAvailability::Free {
                    theme.success
                } else {
                    theme.danger
                };
                div().text_sm().text_color(color).child(status.message())
            }))
            .child(auth::field(
                diddy_i18n::t!("Password"),
                auth::input_row(cx, self.password.clone(), None),
            ))
            .child(auth::field(
                diddy_i18n::t!("Confirm Password"),
                auth::input_row(cx, self.confirmation.clone(), None),
            ));
        if form.token {
            content = content.child(auth::field(
                diddy_i18n::t!("Registration Token"),
                auth::input_row(cx, self.token.clone(), None),
            ));
        }
        if form.email != EmailField::None {
            content = content.child(auth::field(
                form.email.label(),
                auth::input_row(cx, self.email.clone(), None),
            ));
        }
        if !form.terms.is_empty() {
            content = content.child(self.render_terms(&form, cx));
        }
        content.children(browser_notice(&form).map(|notice| {
            div()
                .text_size(fs(13.))
                .text_color(theme.muted_foreground)
                .child(notice)
        }))
    }

    /// "I accept server Terms and Conditions", with a link to each policy.
    fn render_terms(&self, form: &RegistrationForm, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let checked = self.accepted_terms;
        let boxed = div()
            .id("registration-terms")
            .role(Role::CheckBox)
            .flex_none()
            .size(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .border_2()
            .border_color(if checked { theme.primary } else { theme.border })
            .when(checked, |el| {
                el.bg(theme.primary)
                    .child(icon(Icon::Check, px(14.)).color(theme.primary_foreground))
            })
            .when(!self.busy, |el| el.cursor_pointer())
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.busy {
                    this.accepted_terms = !this.accepted_terms;
                    cx.notify();
                }
            }));
        v_flex()
            .gap_1()
            .child(
                h_flex().gap_2().items_center().child(boxed).child(
                    div()
                        .text_sm()
                        .child(diddy_i18n::t!("I accept server Terms and Conditions")),
                ),
            )
            .child(h_flex().flex_wrap().gap_x_3().pl(px(28.)).children(
                form.terms.iter().enumerate().map(|(index, policy)| {
                    browser_link(
                        ("registration-policy", index),
                        policy.name.clone(),
                        &policy.url,
                        self.busy,
                    )
                    .text_color(theme.primary)
                }),
            ))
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
        if self.waiting_for_browser {
            content = content.child(oauth::waiting(
                "browser-signup-cancel",
                cx.theme().muted_foreground,
            ));
        } else if can_create {
            content = content.child(
                Button::new(
                    "browser-signup-create",
                    diddy_i18n::t!("Create account in browser"),
                )
                .primary()
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, _, cx| this.create_in_browser(cx))),
            );
        }
        content.children(account_url.map(|url| {
            browser_link(
                "browser-signup",
                diddy_i18n::t!("Open account website"),
                url,
                self.busy || self.waiting_for_browser,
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
            Some(RegistrationStep::Fallback { .. }) => {
                Button::new("register-fallback", diddy_i18n::t!("Continue")).on_click(cx.listener(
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
            Some(RegistrationStep::EmailSent { .. }) => {
                Button::new("register-email-continue", diddy_i18n::t!("Continue")).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.send(
                            RegistrationCommand::Submit(RegistrationAction::Continue),
                            window,
                            cx,
                        );
                    }),
                )
            }
            Some(RegistrationStep::BrowserSignup { .. } | RegistrationStep::Done) => return None,
        };
        Some(button.primary().large().loading(self.busy))
    }
}

impl Render for RegisterView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let connections = auth::connections_button(cx);
        let mut content = v_flex().gap(px(20.));
        if self.step.is_none() {
            content = content.child(self.homeserver_field(cx));
        }
        let theme = cx.theme();
        let server = oauth::server_label(self.homeserver.read(cx).value());
        content = content.child(
            v_flex()
                .gap(px(4.))
                .child(auth::heading(diddy_i18n::t!("Create an Account")))
                .child(
                    div()
                        .text_size(fs(13.))
                        .text_color(theme.muted_foreground)
                        .child(server_hint(&server, self.step.is_none())),
                ),
        );
        content = content.child(self.render_step(cx));
        content = content.child(
            h_flex()
                .justify_center()
                .gap_1()
                .text_size(fs(14.))
                .child(diddy_i18n::t!("Already have an account?"))
                .child({
                    let disabled = self.busy || self.waiting_for_browser;
                    div()
                        .id("back-to-login")
                        .role(Role::Link)
                        .text_color(theme.primary)
                        .when(disabled, |el| el.opacity(0.5))
                        .when(!disabled, |el| el.cursor_pointer())
                        .child(diddy_i18n::t!("Log In"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.leave_step(true, window, cx)),
                        )
                }),
        );

        auth::page(cx, connections.into_any_element(), content)
            .id("registration")
            .children(self.render_server_menu(cx))
    }
}

pub(super) fn account_link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Link)
        .self_center()
        .text_sm()
        .underline()
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| el.cursor_pointer())
        .child(label.into())
}

fn browser_link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    url: &str,
    disabled: bool,
) -> Stateful<Div> {
    let url = url.to_owned();
    account_link(id, label, disabled).when(!disabled, |el| {
        el.on_click(move |_, _, cx| cx.open_url(&url))
    })
}

fn server_hint(server: &str, editable: bool) -> String {
    if server.is_empty() {
        return diddy_i18n::t!("Pick a server above.").to_owned();
    }
    if editable {
        diddy_i18n::t!(
            "Your account lives on {{server}}. Pick another server above if you prefer.",
            server = server
        )
    } else {
        diddy_i18n::t!("Your account lives on {{server}}.", server = server)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_offer_a_server_change_when_the_picker_is_present() {
        assert_eq!(server_hint("", true), "Pick a server above.");
        assert_eq!(
            server_hint("example.org", true),
            "Your account lives on example.org. Pick another server above if you prefer."
        );
        assert_eq!(
            server_hint("example.org", false),
            "Your account lives on example.org."
        );
    }
}
