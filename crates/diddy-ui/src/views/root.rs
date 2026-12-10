use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{Entity, Window, div};

use super::login::{CreateAccount, ResetPassword};
use super::register::{BackToLogin, RegisterView};
use super::reset_password::ResetPasswordView;
use super::settings::{OpenSettings, SettingsEvent, SettingsView};
use super::{LoginView, Workspace};
use crate::components::{Spinner, v_flex};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{self, ActiveTheme as _};

pub struct DiddyRoot {
    state: Entity<AppState>,
    login: Entity<LoginView>,
    register: Option<Entity<RegisterView>>,
    reset_password: Option<Entity<ResetPasswordView>>,
    workspace: Entity<Workspace>,
    settings: Entity<SettingsView>,
    settings_open: bool,
}

impl DiddyRoot {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let mut unread = state.read(cx).unread_total();
        cx.observe_in(&state, window, move |this, state, window, cx| {
            if matches!(state.read(cx).session, SessionState::LoggedIn { .. }) {
                this.register = None;
                this.reset_password = None;
            }
            let total = state.read(cx).unread_total();
            if unread != total {
                unread = total;
                window.set_window_title(&crate::desktop::window_title(total));
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.state.update(cx, |state, _| {
                state.set_window_focused(window.is_window_active());
            });
        })
        .detach();
        state.update(cx, |state, _| {
            state.set_window_focused(window.is_window_active())
        });
        let login = cx.new(|cx| LoginView::new(window, cx));
        cx.subscribe_in(
            &login,
            window,
            |this, _, event: &CreateAccount, window, cx| {
                let register = cx.new(|cx| RegisterView::new(&event.homeserver, window, cx));
                cx.subscribe_in(&register, window, |this, _, _: &BackToLogin, window, cx| {
                    this.register = None;
                    this.login.update(cx, |login, cx| login.focus(window, cx));
                    cx.notify();
                })
                .detach();
                this.register = Some(register);
                cx.notify();
            },
        )
        .detach();
        cx.subscribe_in(
            &login,
            window,
            |this, _, event: &ResetPassword, window, cx| {
                let reset = cx
                    .new(|cx| ResetPasswordView::new(&event.homeserver, &event.email, window, cx));
                cx.subscribe_in(&reset, window, |this, _, _: &BackToLogin, window, cx| {
                    this.reset_password = None;
                    this.login.update(cx, |login, cx| login.focus(window, cx));
                    cx.notify();
                })
                .detach();
                this.reset_password = Some(reset);
                cx.notify();
            },
        )
        .detach();
        cx.observe(&prefs::store(cx), |_, _, cx| cx.notify())
            .detach();
        let settings = cx.new(|cx| SettingsView::new(window, cx));
        cx.subscribe(
            &settings,
            |this, _, event: &SettingsEvent, cx| match event {
                SettingsEvent::Close => {
                    this.settings_open = false;
                    cx.notify();
                }
            },
        )
        .detach();
        Self {
            state,
            login,
            register: None,
            reset_password: None,
            workspace: cx.new(|cx| Workspace::new(window, cx)),
            settings,
            settings_open: false,
        }
    }
}

impl Render for DiddyRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        window.set_rem_size(theme::rem_size(prefs::current(cx).font_scale));
        let content = match &self.state.read(cx).session {
            SessionState::LoggedOut => {
                if let Some(register) = &self.register {
                    register.clone().into_any_element()
                } else if let Some(reset) = &self.reset_password {
                    reset.clone().into_any_element()
                } else {
                    self.login.clone().into_any_element()
                }
            }
            SessionState::LoggedIn { .. } => self.workspace.clone().into_any_element(),
            SessionState::Restoring => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .child(Spinner::new())
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("Loading session…"),
                )
                .into_any_element(),
        };
        div()
            .size_full()
            .bg(theme.window)
            .text_color(theme.foreground)
            .font_family(theme::ui_font())
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
                this.settings_open = true;
                this.settings
                    .update(cx, |settings, cx| settings.refresh_devices(cx));
                cx.notify();
            }))
            .child(content)
            .when(self.settings_open, |el| el.child(self.settings.clone()))
    }
}
