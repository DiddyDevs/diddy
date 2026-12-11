use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{Entity, Window, div};

use super::backdrop::BackdropView;
use super::connections::{ConnectionsEvent, ConnectionsView, OpenConnections};
use super::login::{CreateAccount, ResetPassword};
use super::quick_search::ToggleQuickSearch;
use super::register::{BackToLogin, RegisterView};
use super::reset_password::ResetPasswordView;
use super::settings::{
    OpenDevicesSettings, OpenProfileSettings, OpenSettings, Page, SettingsEvent, SettingsView,
};
use super::{LoginView, ToastHost, Workspace, auth};
use crate::idle;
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
    /// The "Your connections" dialog, while open.
    connections: Option<Entity<ConnectionsView>>,
    /// [`AppState::core_generation`] the views below were made for.
    core_generation: u64,
    /// The glows and shapes of the Diddy and occasion themes.
    backdrop: Entity<BackdropView>,
    /// The in-app notification toasts.
    toasts: Entity<ToastHost>,
    /// The window title last set, so it is only set again when it changes.
    window_title: String,
}

impl DiddyRoot {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe_in(&state, window, move |this, state, window, cx| {
            if this.core_generation != state.read(cx).core_generation() {
                this.core_generation = state.read(cx).core_generation();
                this.reset_for_account(window, cx);
            }
            if matches!(state.read(cx).session, SessionState::LoggedIn { .. }) {
                this.register = None;
                this.reset_password = None;
            }
            this.update_title(window, cx);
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
        let login = Self::new_login(window, cx);
        let core_generation = state.read(cx).core_generation();
        // "Dynamic Page Title" turned on or off.
        cx.observe_in(&prefs::store(cx), window, |this, _, window, cx| {
            this.update_title(window, cx);
            cx.notify();
        })
        .detach();
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        let settings = Self::new_settings(&workspace, window, cx);
        Self {
            state,
            login,
            register: None,
            reset_password: None,
            workspace,
            settings,
            settings_open: false,
            connections: None,
            core_generation,
            backdrop: cx.new(|cx| BackdropView::new(window, cx)),
            toasts: cx.new(|cx| ToastHost::new(window, cx)),
            window_title: crate::desktop::current_window_title(cx),
        }
    }

    /// Sets the window title when the unread count, the room or space on
    /// screen or "Dynamic Page Title" changed it.
    fn update_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = crate::desktop::current_window_title(cx);
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    /// The settings window of the account on screen; it draws the security
    /// dialogs of that account's workspace.
    fn new_settings(
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SettingsView> {
        let security = workspace.read(cx).security();
        let settings = cx.new(|cx| SettingsView::new(security, window, cx));
        cx.subscribe(
            &settings,
            |this, _, event: &SettingsEvent, cx| match event {
                SettingsEvent::Close => this.close_settings(cx),
            },
        )
        .detach();
        settings
    }

    /// Opens the settings, on their first page or on `page`.
    fn open_settings(&mut self, page: Option<Page>, window: &mut Window, cx: &mut Context<Self>) {
        // Settings are the signed-in user's.
        if !matches!(self.state.read(cx).session, SessionState::LoggedIn { .. }) {
            return;
        }
        self.settings_open = true;
        self.workspace
            .update(cx, |workspace, cx| workspace.set_settings_open(true, cx));
        self.settings.update(cx, |settings, cx| {
            settings.opened(window, cx);
            if let Some(page) = page {
                settings.show_page(page, window, cx);
            }
        });
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.workspace
            .update(cx, |workspace, cx| workspace.set_settings_open(false, cx));
        cx.notify();
    }

    fn new_login(window: &mut Window, cx: &mut Context<Self>) -> Entity<LoginView> {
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
        login
    }

    /// Another account is on screen: start its sign-in and workspace afresh,
    /// the sign-in pre-filled with its server.
    fn reset_for_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.register = None;
        self.reset_password = None;
        self.login = Self::new_login(window, cx);
        let server = self
            .state
            .read(cx)
            .switched_account
            .as_ref()
            .filter(|account| !account.server.is_empty())
            .map(|account| account.server.clone());
        if let Some(server) = server {
            self.login.update(cx, |login, cx| {
                login.set_homeserver(&server, window, cx);
            });
        }
        self.workspace = cx.new(|cx| Workspace::new(window, cx));
        self.settings = Self::new_settings(&self.workspace, window, cx);
        self.settings_open = false;
    }

    fn open_connections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connections.is_some() {
            return;
        }
        let connections = cx.new(|cx| ConnectionsView::new(window, cx));
        cx.subscribe(&connections, |this, _, event: &ConnectionsEvent, cx| {
            match event {
                ConnectionsEvent::Close => this.connections = None,
            }
            cx.notify();
        })
        .detach();
        self.connections = Some(connections);
        cx.notify();
    }
}

impl DiddyRoot {
    /// Opens or closes the quick switcher; ignored while signed out or while
    /// the settings are open.
    pub fn toggle_quick_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let signed_in = matches!(self.state.read(cx).session, SessionState::LoggedIn { .. });
        if signed_in && !self.settings_open {
            self.workspace.update(cx, |workspace, cx| {
                workspace.toggle_quick_search(window, cx)
            });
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
            SessionState::Restoring => auth::splash(cx).into_any_element(),
        };
        div()
            .relative()
            .size_full()
            .bg(theme.window_bg)
            .text_color(theme.foreground)
            .font_family(theme::ui_font())
            // Emoji are drawn from the system's colour emoji font.
            .map(|mut root| {
                root.text_style().font_fallbacks = Some(theme::emoji_fallbacks());
                root
            })
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_settings(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenProfileSettings, window, cx| {
                this.open_settings(Some(Page::Profile), window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenDevicesSettings, window, cx| {
                this.open_settings(Some(Page::Devices), window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenConnections, window, cx| {
                this.open_connections(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleQuickSearch, window, cx| {
                this.toggle_quick_search(window, cx);
            }))
            // First, so its listeners run before any other can stop the event.
            .child(idle::mouse_activity(self.state.clone()))
            .child(self.backdrop.clone())
            .child(content)
            .when(self.settings_open, |el| el.child(self.settings.clone()))
            .when_some(self.connections.clone(), |el, connections| {
                el.child(connections)
            })
            .child(self.toasts.clone())
    }
}
