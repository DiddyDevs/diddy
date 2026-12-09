use diddy_core::LoginRequest;
use gpui::prelude::*;
use gpui::{Entity, EventEmitter, Focusable as _, FontWeight, SharedString, Window, div, px, svg};

use super::register::account_link;

use crate::assets::LOGO_MARK;
use crate::components::{Button, InputEvent, TextInput, v_flex};
use crate::state::AppState;
use crate::theme::{self, ActiveTheme as _};

pub struct LoginView {
    homeserver: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    busy: bool,
    error: Option<SharedString>,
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

        Self {
            homeserver,
            username,
            password,
            busy: false,
            error: None,
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.username.focus_handle(cx), cx);
    }

    fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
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
        cx.spawn(async move |this, cx| {
            let result = login.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}").into());
                }
                cx.notify();
            })
        })
        .detach();
    }
}

impl Render for LoginView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        v_flex().size_full().items_center().justify_center().child(
            v_flex()
                .w(px(360.))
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
                                .child("Sign in to Diddy"),
                        ),
                )
                .child(self.homeserver.clone())
                .child(self.username.clone())
                .child(self.password.clone())
                .children(
                    self.error
                        .clone()
                        .map(|error| div().text_sm().text_color(danger).child(error)),
                )
                .child(
                    Button::new("login", "Sign in")
                        .primary()
                        .loading(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                )
                .child(
                    account_link("create-account", "Create account", self.busy).on_click(
                        cx.listener(|this, _, _, cx| {
                            if !this.busy {
                                cx.emit(CreateAccount {
                                    homeserver: this.homeserver.read(cx).value().to_owned(),
                                });
                            }
                        }),
                    ),
                ),
        )
    }
}
