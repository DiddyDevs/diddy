use diddy_core::{
    RegistrationAction, RegistrationCommand, RegistrationRequest, RegistrationStep,
    RegistrationVerification, normalize_registration_username,
};
use gpui::prelude::*;
use gpui::{
    Div, ElementId, Entity, EventEmitter, Focusable as _, FontWeight, Role, SharedString, Stateful,
    Window, div, px, svg,
};

use crate::assets::LOGO_MARK;
use crate::components::{Button, InputEvent, TextInput, v_flex};
use crate::state::AppState;
use crate::theme::{self, ActiveTheme as _};

pub(super) struct BackToLogin;

pub(super) struct RegisterView {
    homeserver: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    confirmation: Entity<TextInput>,
    token: Entity<TextInput>,
    step: Option<RegistrationStep>,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<BackToLogin> for RegisterView {}

impl RegisterView {
    pub fn new(homeserver: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Homeserver, e.g. matrix.org")
                .default_value(homeserver.to_owned())
        });
        let username = cx.new(|cx| TextInput::new(window, cx).placeholder("Username"));
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });
        let confirmation = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Confirm password")
                .masked(true)
        });
        let token = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Registration token")
                .masked(true)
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

        Self {
            homeserver,
            username,
            password,
            confirmation,
            token,
            step: None,
            busy: false,
            error: None,
        }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.step.is_some() {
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
        if self.busy {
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
                content = content
                    .child(self.homeserver.clone())
                    .child(self.username.clone())
                    .child(self.password.clone())
                    .child(self.confirmation.clone());
            }
            Some(RegistrationStep::Token) => {
                content = content
                    .child("This server requires a registration token.")
                    .child(self.token.clone());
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
            Some(RegistrationStep::BrowserSignup { url }) => {
                content = content
                    .child("This server requires signing up in the browser.")
                    .children(url.as_deref().map(|url| {
                        browser_link("browser-signup", "Open account website", url, self.busy)
                    }));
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

    fn render_continue(&self, cx: &Context<Self>) -> Option<Button> {
        let button = match &self.step {
            None => Button::new("register", "Create account")
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            Some(RegistrationStep::Token) => Button::new("register-token", "Continue")
                .on_click(cx.listener(|this, _, window, cx| this.submit_token(window, cx))),
            Some(RegistrationStep::Terms { .. }) => {
                Button::new("register-terms", "I accept the policies").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.send(
                            RegistrationCommand::Submit(RegistrationAction::AcceptTerms),
                            window,
                            cx,
                        );
                    },
                ))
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
        div()
            .id("registration")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(360.))
                            .gap_3()
                            .child(
                                v_flex()
                                    .items_center()
                                    .gap_2()
                                    .pb_4()
                                    .child(
                                        svg()
                                            .path(LOGO_MARK)
                                            .size(px(56.))
                                            .text_color(theme::brand()),
                                    )
                                    .child(
                                        div()
                                            .text_xl()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Create a Matrix account"),
                                    ),
                            )
                            .child(self.render_step(cx))
                            .when(
                                self.step.is_some() && self.step != Some(RegistrationStep::Done),
                                |el| {
                                    el.child(
                                        account_link(
                                            "edit-account",
                                            "Edit account details",
                                            self.busy,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.leave_step(false, window, cx)
                                            }),
                                        ),
                                    )
                                },
                            )
                            .child(
                                account_link("back-to-login", "Back to login", self.busy).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.leave_step(true, window, cx)
                                    }),
                                ),
                            ),
                    ),
            )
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
