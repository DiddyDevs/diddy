use std::time::Duration;

use diddy_core::{LoginOptions, LoginRequest, OAuthLoginRequest};
use gpui::prelude::*;
use gpui::{
    Entity, EventEmitter, Focusable as _, FontWeight, SharedString, Task, Window, div, px, svg,
};

use super::oauth;
use super::register::account_link;

use crate::assets::LOGO_MARK;
use crate::components::{Button, InputEvent, TextInput, v_flex};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// The height of a [`Button`]; the browser row reserves it while discovery runs.
const BROWSER_ROW_HEIGHT: f32 = 32.;

pub struct LoginView {
    homeserver: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    busy: bool,
    error: Option<SharedString>,
    /// What the homeserver offers; `None` until known, which shows the
    /// password form so that nothing is ever locked away.
    options: Option<LoginOptions>,
    /// The lookup for the homeserver as currently typed; `None` until the
    /// view is first shown.
    discovery: Option<Task<()>>,
    /// The browser is open and Diddy waits for it.
    waiting_for_browser: bool,
}

pub(super) struct CreateAccount {
    pub homeserver: String,
}

impl EventEmitter<CreateAccount> for LoginView {}

impl LoginView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Homeserver, e.g. matrix.org")
                .default_value("matrix.org")
        });
        let username = cx.new(|cx| TextInput::new(window, cx).placeholder("Username"));
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });

        // The homeserver is prefilled, so most people start with the username.
        window.focus(&username.focus_handle(cx), cx);

        for input in [&homeserver, &username, &password] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            })
            .detach();
        }
        cx.subscribe(&homeserver, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                // A browser login for the previous server is moot.
                this.cancel_browser_login(cx);
                this.discover(oauth::DISCOVERY_DELAY, cx);
            }
        })
        .detach();

        Self {
            homeserver,
            username,
            password,
            busy: false,
            error: None,
            options: None,
            discovery: None,
            waiting_for_browser: false,
        }
    }

    /// Asks the homeserver (after `delay`) whether it offers browser login
    /// and whether passwords still work.
    fn discover(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.options = None;
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        self.discovery = Some(oauth::discover(
            homeserver,
            delay,
            cx,
            // A failed lookup leaves the password form, which also shows the
            // real error when the user submits it.
            |this, options, cx| {
                this.options = options;
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn browser_login_offered(&self) -> bool {
        self.options.as_ref().is_some_and(|options| options.oauth)
    }

    /// The password form stays unless the server is known to only do OAuth.
    fn password_login_offered(&self) -> bool {
        self.options
            .as_ref()
            .is_none_or(|options| options.password || !options.oauth)
    }

    fn start_browser_login(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.waiting_for_browser {
            return;
        }
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        if homeserver.is_empty() {
            self.error = Some("Enter a homeserver.".into());
            cx.notify();
            return;
        }
        self.waiting_for_browser = true;
        self.error = None;
        cx.notify();
        oauth::start(
            OAuthLoginRequest {
                homeserver,
                create_account: false,
            },
            cx,
            |this, result, cx| {
                this.waiting_for_browser = false;
                // Success switches the app to the signed-in view.
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}").into());
                }
                cx.notify();
            },
        );
    }

    fn cancel_browser_login(&mut self, cx: &mut Context<Self>) {
        if self.waiting_for_browser {
            oauth::cancel(cx);
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.username.focus_handle(cx), cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.waiting_for_browser {
            return;
        }
        // Servers without passwords have nothing to submit but the browser.
        if !self.password_login_offered() {
            return self.start_browser_login(cx);
        }
        let request = LoginRequest {
            homeserver: self.homeserver.read(cx).value().to_string(),
            username: self.username.read(cx).value().to_string(),
            password: self.password.read(cx).value().to_string(),
        };
        if request.homeserver.trim().is_empty()
            || request.username.trim().is_empty()
            || request.password.is_empty()
        {
            self.error = Some("Please fill in all fields.".into());
            cx.notify();
            return;
        }

        self.busy = true;
        self.error = None;
        cx.notify();

        let login = AppState::global(cx).read(cx).core().login(request);
        cx.spawn_in(window, async move |this, cx| {
            let result = login.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        // The form outlives the session: after signing out it
                        // would otherwise still hold the password, one Enter
                        // away from signing back in.
                        this.password
                            .update(cx, |password, cx| password.set_value("", window, cx));
                    }
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }
}

impl Render for LoginView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Not in `new`: the view also exists while a saved session is being
        // restored, and that must not contact the default homeserver.
        if self.discovery.is_none() {
            self.discover(Duration::ZERO, cx);
        }
        let danger = cx.theme().danger;
        let primary = cx.theme().primary;
        let muted = cx.theme().muted_foreground;
        let waiting = self.waiting_for_browser;
        let password_form = self.password_login_offered();
        let browser = if waiting {
            Some(oauth::waiting("login-browser-cancel", muted).into_any_element())
        } else {
            self.browser_login_offered().then(|| {
                let label = format!(
                    "Continue with {}",
                    oauth::server_label(self.homeserver.read(cx).value())
                );
                let button = Button::new("login-browser", label)
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.start_browser_login(cx)));
                // With the password form below, the browser is the alternative.
                if password_form {
                    button
                } else {
                    button.primary()
                }
                .into_any_element()
            })
        };
        v_flex().size_full().items_center().justify_center().child(
            v_flex()
                .w(px(360.))
                .gap_3()
                .child(
                    v_flex()
                        .items_center()
                        .gap_2()
                        .pb_4()
                        .child(svg().path(LOGO_MARK).size(px(56.)).text_color(primary))
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Sign in to Diddy"),
                        ),
                )
                .child(self.homeserver.clone())
                .when(password_form, |el| {
                    el.child(self.username.clone()).child(self.password.clone())
                })
                .children(
                    self.error
                        .clone()
                        .map(|error| div().text_sm().text_color(danger).child(error)),
                )
                .when(password_form, |el| {
                    el.child(
                        Button::new("login", "Sign in")
                            .primary()
                            .loading(self.busy)
                            .disabled(waiting)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                })
                // Always keeps the height of a button: whether the browser row
                // appears (discovery finishes) must not move the form below it.
                .child(div().min_h(px(BROWSER_ROW_HEIGHT)).children(browser))
                .child(
                    account_link("create-account", "Create account", self.busy || waiting)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.busy && !this.waiting_for_browser {
                                cx.emit(CreateAccount {
                                    homeserver: this.homeserver.read(cx).value().to_owned(),
                                });
                            }
                        })),
                ),
        )
    }
}
