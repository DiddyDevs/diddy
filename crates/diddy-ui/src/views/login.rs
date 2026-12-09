use diddy_core::LoginRequest;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, label::Label, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, FontWeight, SharedString, Window, px, svg};

use crate::assets::LOGO_MARK;
use crate::state::AppState;
use crate::theme;

pub struct LoginView {
    homeserver: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    busy: bool,
    error: Option<SharedString>,
}

impl LoginView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let homeserver = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Homeserver, e.g. matrix.org")
                .default_value("matrix.org")
        });
        let username = cx.new(|cx| InputState::new(window, cx).placeholder("Username"));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });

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
        let theme = cx.theme();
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
                            Label::new("Sign in to Diddy")
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD),
                        ),
                )
                .child(Input::new(&self.homeserver))
                .child(Input::new(&self.username))
                .child(Input::new(&self.password))
                .children(
                    self.error
                        .clone()
                        .map(|error| Label::new(error).text_sm().text_color(theme.danger)),
                )
                .child(
                    Button::new("login")
                        .primary()
                        .label("Sign in")
                        .loading(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                ),
        )
    }
}
