use std::time::Duration;

use diddy_core::{LoginOptions, LoginRequest, OAuthLoginRequest, normalize_reset_email};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, Entity, EventEmitter, Focusable as _, Pixels, Point,
    SharedString, Task, Window, div, px,
};

use super::{auth, oauth};

use crate::components::{Button, ContextMenu, InputEvent, TextInput, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// The servers the previous client offers in its homeserver picker
/// (`config.json` `homeserverList`).
const SERVERS: [&str; 5] = [
    "converser.eu",
    "matrix.org",
    "mozilla.org",
    "unredacted.org",
    "xmr.se",
];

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
    /// The homeserver picker is open.
    server_menu: Option<Point<Pixels>>,
    /// The username hint is open.
    hint_menu: Option<Point<Pixels>>,
}

pub(super) struct CreateAccount {
    pub homeserver: String,
}

impl EventEmitter<CreateAccount> for LoginView {}

/// "Forget Password?": open the reset page for this homeserver.
pub(super) struct ResetPassword {
    pub homeserver: String,
    /// The username field when it holds an email address.
    pub email: String,
}

impl EventEmitter<ResetPassword> for LoginView {}

impl LoginView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The sign-in inputs sit in the grey rows of [`auth`], so they draw
        // only their text.
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Homeserver, e.g. matrix.org")
                .default_value("matrix.org")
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
            server_menu: None,
            hint_menu: None,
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

    fn cancel_browser_login(&mut self, cx: &mut App) {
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

    /// Runs a command whose backend is still open and shows its message.
    fn report_planned<T: Send + 'static>(
        &mut self,
        future: impl std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let error = future.await.err();
            this.update(cx, |this, cx| {
                if let Some(error) = error {
                    this.error = Some(format!("{error:#}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The homeserver row of the previous client: a text input in the grey
    /// row, with the picker chevron at its right end.
    fn homeserver_field(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let chevron = auth::row_button(
            "homeserver-picker",
            px(32.),
            theme.ghost_hover,
            icon(Icon::ChevronBottom, px(20.)),
            cx.listener(|this, event: &ClickEvent, _, cx| {
                this.server_menu = Some(event.position());
                cx.notify();
            }),
        );
        auth::field(
            "Homeserver",
            auth::input_row(
                cx,
                self.homeserver.clone(),
                Some(chevron.into_any_element()),
            ),
        )
    }

    fn username_field(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let hint = auth::row_button(
            "username-hint",
            px(26.),
            theme.ghost_hover,
            icon(Icon::Info, px(16.)),
            cx.listener(|this, event: &ClickEvent, _, cx| {
                this.hint_menu = Some(event.position());
                cx.notify();
            }),
        );
        auth::field(
            "Username",
            auth::input_row(cx, self.username.clone(), Some(hint.into_any_element())),
        )
    }

    fn password_field(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let masked = self.password.read(cx).is_masked();
        let eye = auth::row_button(
            "password-eye",
            px(26.),
            theme.ghost_hover,
            icon(if masked { Icon::EyeBlind } else { Icon::Eye }, px(16.)),
            cx.listener(|this, _, _, cx| {
                this.password
                    .update(cx, |input, cx| input.toggle_masked(cx));
                cx.notify();
            }),
        );
        let link = auth::text_link(
            "forget-password",
            "Forget Password?",
            theme.link,
            cx.listener(|this, _, _, cx| {
                if this.busy || this.waiting_for_browser {
                    return;
                }
                this.error = None;
                cx.emit(ResetPassword {
                    homeserver: this.homeserver.read(cx).value().trim().to_owned(),
                    email: normalize_reset_email(this.username.read(cx).value())
                        .unwrap_or_default(),
                });
            }),
        );
        auth::field(
            "Password",
            v_flex()
                .gap(px(4.))
                .child(auth::input_row(
                    cx,
                    self.password.clone(),
                    Some(eye.into_any_element()),
                ))
                .child(div().flex().justify_end().child(link)),
        )
    }

    /// The picker menu of [`SERVERS`].
    fn render_server_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.server_menu?;
        let this = cx.weak_entity();
        let dismiss = this.clone();
        let mut menu = ContextMenu::new(position, move |_, cx| {
            dismiss
                .update(cx, |this, cx| {
                    this.server_menu = None;
                    cx.notify();
                })
                .ok();
        });
        for server in SERVERS {
            let this = this.clone();
            menu = menu.item(server, None, false, move |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.server_menu = None;
                    this.homeserver.update(cx, |input, cx| {
                        input.set_value(server, window, cx);
                    });
                    cx.notify();
                })
                .ok();
            });
        }
        Some(menu)
    }

    /// The username hint of the previous client (`UsernameHint`).
    fn render_hint_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.hint_menu?;
        let server = oauth::server_label(self.homeserver.read(cx).value());
        let this = cx.weak_entity();
        let menu = ContextMenu::new(position, move |_, cx| {
            this.update(cx, |this, cx| {
                this.hint_menu = None;
                cx.notify();
            })
            .ok();
        });
        Some(
            menu.item("Username: user123", None, true, |_, _, _| {})
                .item(
                    format!("Matrix ID: @user123:{server}"),
                    None,
                    true,
                    |_, _, _| {},
                )
                .item("E-mail: user123@example.org", None, true, |_, _, _| {}),
        )
    }
}

impl Render for LoginView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Not in `new`: the view also exists while a saved session is being
        // restored, and that must not contact the default homeserver.
        if self.discovery.is_none() {
            self.discover(Duration::ZERO, cx);
        }
        // Copied out: the fields below borrow `cx` mutably.
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        let waiting = self.waiting_for_browser;
        let password_form = self.password_login_offered();
        let label = oauth::server_label(self.homeserver.read(cx).value());

        let connections = Button::new("connections", "Connections")
            .ghost()
            .pill()
            .before(icon(Icon::Link, px(16.)))
            .on_click(cx.listener(|this, _, _, cx| {
                let core = AppState::global(cx).read(cx).core().clone();
                this.report_planned(core.connection_profiles(), cx);
            }));

        let browser: Option<AnyElement> = if waiting {
            Some(oauth::waiting("login-browser-cancel", muted).into_any_element())
        } else if self.browser_login_offered() {
            // The previous client calls this "Continue with SSO"; the list of
            // identity providers (its per-provider labels) needs a Core
            // command that does not exist yet.
            let mut button = Button::new("login-browser", "Continue with SSO")
                .disabled(self.busy)
                .large()
                .on_click(cx.listener(|this, _, _, cx| this.start_browser_login(cx)));
            // With the password form below, the browser is the alternative.
            button = if password_form {
                button.secondary()
            } else {
                button.primary()
            };
            Some(button.into_any_element())
        } else {
            None
        };

        let mut fields = v_flex().gap(px(16.));
        fields = fields.child(self.username_field(cx));
        fields = fields.child(self.password_field(cx));
        fields = fields.child(
            Button::new("login", "Login")
                .primary()
                .large()
                .loading(self.busy)
                .disabled(waiting)
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
        );
        fields = fields.children(
            self.error
                .clone()
                .map(|error| div().text_sm().text_color(danger).child(error)),
        );

        let mut form = v_flex()
            .gap(px(20.))
            .child(auth::heading("Login"))
            .child(fields);
        if let Some(browser) = browser {
            // The divider only between the password form and the browser.
            if password_form {
                form = form.child(auth::or_divider(cx));
            }
            form = form.child(browser);
        }
        form = form.child(
            v_flex()
                .gap(px(8.))
                .mt(px(20.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .text_size(px(13.))
                        .child("New here?"),
                )
                .child(
                    Button::new("create-account", format!("Create an account on {label}"))
                        .secondary()
                        .large()
                        .disabled(self.busy || waiting)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.busy && !this.waiting_for_browser {
                                cx.emit(CreateAccount {
                                    homeserver: this.homeserver.read(cx).value().to_owned(),
                                });
                            }
                        })),
                ),
        );

        let mut content = v_flex().gap(px(44.));
        content = content.child(self.homeserver_field(cx));
        content = content.child(form);

        let mut page = auth::page(cx, connections.into_any_element(), content);
        if let Some(menu) = self.render_server_menu(cx) {
            page = page.child(menu);
        }
        if let Some(menu) = self.render_hint_menu(cx) {
            page = page.child(menu);
        }
        page
    }
}
