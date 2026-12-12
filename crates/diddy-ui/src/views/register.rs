use std::time::Duration;

use diddy_core::{
    LoginOptions, OAuthLoginRequest, RegistrationAction, RegistrationCommand, RegistrationRequest,
    RegistrationStep, RegistrationVerification, UsernameAvailability,
    normalize_registration_username,
};
use gpui::prelude::*;
use gpui::{
    Div, ElementId, Entity, EventEmitter, Focusable as _, Pixels, Point, Role, SharedString,
    Stateful, Task, Window, div, px,
};

use super::login::ServerPicker;
use super::{auth, oauth};
use crate::components::{Button, InputEvent, TextInput, h_flex, v_flex};

use crate::state::AppState;
use crate::theme::ActiveTheme as _;

pub(super) struct BackToLogin;

impl ServerPicker for RegisterView {
    fn menu_position(&mut self) -> &mut Option<Point<Pixels>> {
        &mut self.server_menu
    }

    fn server_input(&self) -> &Entity<TextInput> {
        &self.homeserver
    }
}

pub(super) struct RegisterView {
    server_menu: Option<Point<Pixels>>,
    availability: Option<UsernameAvailability>,
    name_lookup: Option<Task<()>>,
    homeserver: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    confirmation: Entity<TextInput>,
    token: Entity<TextInput>,
    step: Option<RegistrationStep>,
    busy: bool,
    /// What the homeserver offers; `None` if it could not be asked, which
    /// shows the form.
    options: Option<LoginOptions>,
    /// The lookup is still running, so it is not known yet whether there is a
    /// form to fill in.
    checking: bool,
    /// The lookup for the homeserver as currently typed.
    discovery: Option<Task<()>>,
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
                .placeholder("Homeserver, e.g. matrix.org")
                .default_value(homeserver.to_owned())
                .bare(true)
                .text_size(15.)
        });
        let username = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Username")
                .bare(true)
                .text_size(15.)
        });
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Password")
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
        let token = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Registration Token")
                .masked(true)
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
                this.submit_token(window, cx);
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
            server_menu: None,
            availability: None,
            name_lookup: None,
            homeserver,
            username,
            password,
            confirmation,
            token,
            step: None,
            busy: false,
            options: None,
            checking: true,
            discovery: None,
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
        self.availability = None;
        self.options = None;
        self.checking = true;
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        self.discovery = Some(oauth::discover(
            homeserver,
            delay,
            cx,
            |this, options, cx| {
                this.options = options;
                this.checking = false;
                this.lookup_username(cx);
                cx.notify();
            },
        ));
        cx.notify();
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
        let confirmation = self.confirmation.read(cx).value();
        if homeserver.is_empty() || password.is_empty() || confirmation.is_empty() {
            return self.show_error("Please fill in all fields.", cx);
        }
        if password != confirmation {
            return self.show_error("The passwords do not match.", cx);
        }
        let username = match normalize_registration_username(self.username.read(cx).value()) {
            Ok(username) => username,
            Err(error) => return self.show_error(error.to_string(), cx),
        };
        let request = RegistrationRequest {
            homeserver,
            username,
            password: password.to_owned(),
        };
        self.send(RegistrationCommand::Start(request), window, cx);
    }

    fn submit_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !matches!(self.step, Some(RegistrationStep::Token)) {
            return;
        }
        let token = self.token.read(cx).value().trim().to_owned();
        if token.is_empty() {
            return self.show_error("Enter the registration token.", cx);
        }
        self.send(
            RegistrationCommand::Submit(RegistrationAction::Token(token)),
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
                            .child("Checking the server…"),
                    ),
                    Some(options) => content.child(self.render_browser_signup(
                        options.account_url.as_deref(),
                        options.oauth_registration,
                        cx,
                    )),
                    None => content
                        .child(auth::field(
                            "Username",
                            auth::input_row(cx, self.username.clone(), None),
                        ))
                        .children(self.availability.map(|status| {
                            let color = if status == UsernameAvailability::Free {
                                cx.theme().success
                            } else {
                                cx.theme().danger
                            };
                            div().text_sm().text_color(color).child(status.message())
                        }))
                        .child(auth::field(
                            "Password",
                            auth::input_row(cx, self.password.clone(), None),
                        ))
                        .child(auth::field(
                            "Confirm Password",
                            auth::input_row(cx, self.confirmation.clone(), None),
                        )),
                };
            }
            Some(RegistrationStep::Token) => {
                content = content
                    .child("This server requires a registration token.")
                    .child(auth::field(
                        "Registration Token",
                        auth::input_row(cx, self.token.clone(), None),
                    ));
            }
            Some(RegistrationStep::Terms { policies }) => {
                content = content
                    .child("Review and accept the server’s policies to continue.")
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
                        "Complete the CAPTCHA in your browser, then return here."
                    }
                    RegistrationVerification::Email => {
                        "Verify your email address in your browser, then return here."
                    }
                };
                content = content.child(message).child(browser_link(
                    "registration-fallback",
                    "Open verification in browser",
                    url,
                    self.busy,
                ));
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
            "This server requires signing up in the browser."
        } else {
            "This server does not allow signing up from Diddy. Ask its administrator for an account."
        };
        let mut content = v_flex().gap_3().child(message);
        if self.waiting_for_browser {
            content = content.child(oauth::waiting(
                "browser-signup-cancel",
                cx.theme().muted_foreground,
            ));
        } else if can_create {
            content = content.child(
                Button::new("browser-signup-create", "Create account in browser")
                    .primary()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.create_in_browser(cx))),
            );
        }
        content.children(account_url.map(|url| {
            browser_link(
                "browser-signup",
                "Open account website",
                url,
                self.busy || self.waiting_for_browser,
            )
        }))
    }

    fn render_continue(&self, cx: &Context<Self>) -> Option<Button> {
        let button = match &self.step {
            None if self.checking || self.browser_only().is_some() => return None,
            None => Button::new("register", "Create Account")
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            Some(RegistrationStep::Token) => Button::new("register-token", "Continue")
                .on_click(cx.listener(|this, _, window, cx| this.submit_token(window, cx))),
            Some(RegistrationStep::Terms { .. }) => {
                Button::new("register-terms", "I accept server Terms and Conditions").on_click(
                    cx.listener(|this, _, window, cx| {
                        this.send(
                            RegistrationCommand::Submit(RegistrationAction::AcceptTerms),
                            window,
                            cx,
                        );
                    }),
                )
            }
            Some(RegistrationStep::Fallback { .. }) => Button::new("register-fallback", "Continue")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send(
                        RegistrationCommand::Submit(RegistrationAction::Continue),
                        window,
                        cx,
                    );
                })),
            Some(RegistrationStep::BrowserSignup { .. } | RegistrationStep::Done) => return None,
        };
        Some(button.primary().loading(self.busy))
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
                .child(auth::heading("Create an Account"))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child(server_hint(&server, self.step.is_none())),
                ),
        );
        content = content.child(self.render_step(cx));
        if self.step.is_some() && self.step != Some(RegistrationStep::Done) {
            content = content.child(
                account_link(
                    "edit-account",
                    "Edit account details",
                    self.busy || self.waiting_for_browser,
                )
                .on_click(cx.listener(|this, _, window, cx| this.leave_step(false, window, cx))),
            );
        }
        content = content.child(
            h_flex()
                .justify_center()
                .gap_1()
                .text_sm()
                .child("Already have an account?")
                .child(
                    account_link(
                        "back-to-login",
                        "Log in",
                        self.busy || self.waiting_for_browser,
                    )
                    .text_color(theme.primary)
                    .on_click(cx.listener(|this, _, window, cx| this.leave_step(true, window, cx))),
                ),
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
        return "Pick a server above.".to_owned();
    }
    let mut hint = format!("Your account lives on {server}.");
    if editable {
        hint.push_str(" Pick another server above if you prefer.");
    }
    hint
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
