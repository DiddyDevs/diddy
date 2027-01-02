#[cfg(target_family = "wasm")]
mod browser_back;
mod sign_in;

use web_time::{Duration, Instant};

use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{
    App, DismissEvent, DispatchPhase, Edges, Entity, FocusHandle, Focusable as _, MouseButton,
    MouseDownEvent, NavigationDirection, StyleRefinement, Task, Window, WindowBackgroundAppearance,
    canvas, div, px,
};

use super::backdrop::BackdropView;
use super::connection_recovery::{self, Recovery};
use super::connections::{ConnectionsEvent, ConnectionsView, OpenConnections, OpenConnectionsMenu};
use super::intro::{Intro, IntroOpen, OpenIntro};
use super::login::{CreateAccount, ResetPassword, password_reset};
use super::myinstants::{MyInstantsEvent, MyInstantsImport, OpenMyInstantsImport};
use super::phone::{self, Insets};
use super::proxy::{OpenProxy, ProxyClosed, ProxyDialog};
use super::quick_search::ToggleQuickSearch;
use super::register::{BackToLogin, RegisterView};
use super::reset_password::ResetPasswordView;
use super::security::{AskToLogOut, SetUpRecovery, VerifySession};
use super::settings::{
    OpenDevicesSettings, OpenProfileSettings, OpenSettings, OpenShortcuts, Page, SettingsEvent,
    SettingsView,
};
use super::titlebar;
use super::{LoginView, ToastHost, Workspace, auth, incoming_call};
use crate::components::press;
use crate::components::sheet::behind_screen;
use crate::idle;
use crate::phone_model::is_phone;
use crate::phone_model::nav::Nav;
use crate::settings as prefs;
use crate::startup_stats;
use crate::state::{AppState, StateChange};
use crate::theme::{self, ActiveTheme as _};
use crate::visits_model::Direction;

/// How long the closed settings stay for when they are opened again.
const KEEP_SETTINGS: Duration = Duration::from_secs(20);

pub struct DiddyRoot {
    state: Entity<AppState>,
    /// Has the keyboard when nothing else on the screen can.
    focus: FocusHandle,
    /// Whether the last frame had the workspace, and not the sign-in or the
    /// connection card.
    workspace_shown: bool,
    /// The settings of a phone hide everything else.
    hidden: bool,
    login: Entity<LoginView>,
    register: Option<Entity<RegisterView>>,
    reset_password: Option<Entity<ResetPasswordView>>,
    /// On a phone those two slide over the sign-in.
    sign_in_nav: Nav,
    workspace: Entity<Workspace>,
    /// Built when it opens and dropped some time after it closed: it takes
    /// dozens of inputs and the pictures of its pages.
    settings: Option<Entity<SettingsView>>,
    settings_drop: Option<Task<()>>,
    settings_open: bool,
    intro: Option<Entity<Intro>>,
    /// The account menu or the "Your connections" dialog.
    connections: Option<Entity<ConnectionsView>>,
    /// The "Import from MyInstants" dialog, while open.
    myinstants: Option<Entity<MyInstantsImport>>,
    /// The "Proxy" dialog, while open.
    proxy: Option<Entity<ProxyDialog>>,
    /// [`AppState::core_generation`] the views below were made for.
    core_generation: u64,
    /// The glows and shapes of the Diddy and occasion themes.
    backdrop: Entity<BackdropView>,
    /// The in-app notification toasts.
    toasts: Entity<ToastHost>,
    /// Whether the system was asked to blur what is behind the window.
    sees_through: bool,
    /// The window title last set, so it is only set again when it changes.
    window_title: String,
    /// Whether the connection card is due, see [`Recovery`].
    recovery: Recovery,
    /// Whether the last look at the session found it signed in.
    was_logged_in: bool,
    /// The browser's history, which follows what there is to go back from.
    #[cfg(target_family = "wasm")]
    browser_back: browser_back::BrowserBack,
}

/// What gets the keyboard when nothing on the screen has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keyboard {
    Workspace,
    Settings,
    /// The window itself: actions work, no field is written in.
    Window,
}

/// The introduction lies over the settings, those over the workspace.
fn keyboard_for(workspace_shown: bool, settings_open: bool, intro_open: bool) -> Keyboard {
    if intro_open {
        Keyboard::Window
    } else if settings_open {
        Keyboard::Settings
    } else if workspace_shown {
        Keyboard::Workspace
    } else {
        Keyboard::Window
    }
}

impl DiddyRoot {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let phone = |window: &Window| {
            let size = window.viewport_size();
            is_phone(size.width.into(), size.height.into())
        };
        state.update(cx, |state, cx| state.set_phone(phone(window), cx));
        let settings = prefs::get(cx).clone();
        theme::apply(window.appearance(), &settings, cx);
        cx.observe_window_bounds(window, move |this, window, cx| {
            let phone = phone(window);
            if this.state.read(cx).phone != phone {
                this.state
                    .update(cx, |state, cx| state.set_phone(phone, cx));
                let settings = prefs::get(cx).clone();
                theme::apply(window.appearance(), &settings, cx);
                window.refresh();
            }
        })
        .detach();
        cx.observe_in(&state, window, move |this, state, window, cx| {
            let logged_in = matches!(state.read(cx).session, SessionState::LoggedIn { .. });
            let signed_out = state.read(cx).session == SessionState::LoggedOut;
            if let Some(reset) = password_reset(this.was_logged_in, logged_in) {
                this.login.update(cx, |login, cx| {
                    login.reset_password_field(reset, window, cx);
                });
            }
            if this.core_generation != state.read(cx).core_generation() {
                this.core_generation = state.read(cx).core_generation();
                this.reset_for_account(window, cx);
                this.restart_recovery(window, cx);
            } else if logged_in && !this.was_logged_in {
                this.restart_recovery(window, cx);
            } else if signed_out && this.was_logged_in {
                // Both still hold what the user who has left was doing, the drafts for one.
                this.close_settings(cx);
                this.settings = None;
                this.workspace = cx.new(|cx| Workspace::new(window, cx));
                // It takes the keyboard by itself only the first time it shows.
                cx.on_next_frame(window, |this, window, cx| {
                    this.login.update(cx, |login, cx| login.focus(window, cx));
                });
            }
            this.was_logged_in = logged_in;
            if logged_in {
                this.register = None;
                this.reset_password = None;
            }
            this.recovery.observe(&state.read(cx).sync);
            this.update_title(window, cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &state,
            window,
            |this, _, change: &StateChange, window, cx| {
                if matches!(
                    change,
                    StateChange::RoomActivity | StateChange::AccountUnread
                ) {
                    this.update_title(window, cx);
                }
            },
        )
        .detach();
        crate::hidden_window::follow(window, cx);
        #[cfg(target_family = "wasm")]
        crate::wake::follow_page(window);
        cx.observe_window_activation(window, |this, window, cx| {
            let focused = window.is_window_active();
            let changed = this
                .state
                .update(cx, |state, _| state.set_window_focused(focused));
            if window.is_window_active() {
                // Back from the settings of the phone, perhaps.
                prefs::follow_system(cx);
                crate::phone_alerts::refresh_access(cx);
            }
            if changed && crate::native::native(cx).is_some() {
                crate::phone_alerts::cancel_arrival(cx);
                this.state.update(cx, AppState::hand_over_ringing);
            }
        })
        .detach();
        state.update(cx, |state, _| {
            state.set_window_focused(window.is_window_active());
        });
        let login = Self::new_login(window, cx);
        let core_generation = state.read(cx).core_generation();
        // "Dynamic Page Title" turned on or off.
        cx.observe_in(&prefs::store(cx), window, |this, _, window, cx| {
            this.update_title(window, cx);
            cx.notify();
        })
        .detach();
        // The memory figure of the corner indicator changed.
        if let Some(stats) = startup_stats::store(cx) {
            cx.observe(&stats, |_, _, cx| cx.notify()).detach();
        }
        // What had the keyboard is gone from the screen: a search field, a dialog, the message
        // field of a room whose call shows instead. Keys and actions would start at the window
        // then and pass by everything that hears them: the settings button, "Verify" and
        // shortcuts would do nothing. What was around it takes over, if it is still there.
        cx.on_focus_lost(window, |this, window, cx| {
            match window.focus_lost_restore_target(cx) {
                Some(around) => around.focus(window, cx),
                None => this.focus_what_shows(window, cx),
            }
        })
        .detach();
        cx.observe_global_in::<theme::Theme>(window, |this, window, cx| {
            this.follow_theme(window, cx);
        })
        .detach();
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        let intro = (!prefs::get(cx).matrix_intro_seen).then(|| Self::intro(window, cx));
        cx.set_global(IntroOpen(intro.is_some()));
        #[cfg(target_family = "wasm")]
        let browser_back = browser_back::BrowserBack::start(window, cx);
        let mut root = Self {
            state,
            focus: cx.focus_handle(),
            workspace_shown: false,
            hidden: false,
            login,
            register: None,
            reset_password: None,
            sign_in_nav: Nav::default(),
            workspace,
            settings: None,
            settings_drop: None,
            settings_open: false,
            intro,
            connections: None,
            myinstants: None,
            proxy: None,
            core_generation,
            backdrop: cx.new(|cx| BackdropView::new(window, cx)),
            toasts: cx.new(|cx| ToastHost::new(window, cx)),
            sees_through: false,
            window_title: crate::desktop::current_window_title(cx),
            recovery: Recovery::new(Instant::now()),
            was_logged_in: false,
            #[cfg(target_family = "wasm")]
            browser_back,
        };
        root.follow_theme(window, cx);
        root
    }

    /// Has the system blur what is behind the window while the theme lets it show through.
    fn follow_theme(&mut self, window: &Window, cx: &App) {
        let through = cx.theme().sees_through();
        if self.sees_through != through {
            self.sees_through = through;
            window.set_background_appearance(if through {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Opaque
            });
        }
    }

    pub fn backdrop(&self) -> Entity<BackdropView> {
        self.backdrop.clone()
    }

    pub(crate) fn workspace(&self) -> Entity<Workspace> {
        self.workspace.clone()
    }

    /// Starts the wait for the first sync afresh, and draws the connection
    /// card again if it takes too long.
    fn restart_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recovery = Recovery::new(Instant::now());
        self.schedule_recovery_check(window, cx);
    }

    /// Looks again when the first sync becomes slow: nothing else would
    /// redraw by itself while the sync state does not change.
    fn schedule_recovery_check(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(connection_recovery::SLOW_AFTER)
                .await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// "Retry" of the connection card.
    fn retry_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recovery.retry(Instant::now());
        self.schedule_recovery_check(window, cx);
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |_, _| {
            if let Err(err) = core.retry_sync().await {
                tracing::warn!("could not restart the sync: {err:#}");
            }
        })
        .detach();
        cx.notify();
    }

    /// Sets the window title when the unread count, the room or space on
    /// screen or "Dynamic Page Title" changed it.
    fn update_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = crate::desktop::current_window_title(cx);
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        // The number of the title, on the icon of the installed web app as well.
        #[cfg(target_family = "wasm")]
        crate::browser_notifications::badge(cx);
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

    /// Gives the keyboard to something that is on the screen: a focus on anything else is none.
    pub(super) fn focus_what_shows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.as_ref().filter(|_| self.settings_open);
        match (
            keyboard_for(
                self.workspace_shown,
                settings.is_some(),
                self.intro.is_some(),
            ),
            settings,
        ) {
            (Keyboard::Settings, Some(settings)) => settings.focus_handle(cx).focus(window, cx),
            (Keyboard::Workspace, _) => self
                .workspace
                .update(cx, |workspace, cx| workspace.leave_fields(window, cx)),
            _ => self.focus.focus(window, cx),
        }
    }

    /// The tab on screen of a phone was pressed again.
    pub fn lists_to_top(&mut self, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| workspace.lists_to_top(cx));
    }

    /// The back button of a phone, wherever it is.
    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.settings.clone().filter(|_| self.settings_open) {
            Some(settings) => settings.update(cx, |settings, cx| settings.go_back(window, cx)),
            None if self.register.is_some() || self.reset_password.is_some() => {
                self.leave_sign_in_page(window, cx)
            }
            None => self
                .workspace
                .update(cx, |workspace, cx| workspace.go_back(window, cx)),
        }
    }

    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(None, window, cx);
    }

    pub fn open_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Some(Page::Account), window, cx);
    }

    pub fn open_profile_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Some(Page::Profile), window, cx);
    }

    /// Opens the list of keyboard shortcuts, which a phone layout does not have. Settings that
    /// are open keep what is on their pages.
    pub fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if state.phone || !matches!(state.session, SessionState::LoggedIn { .. }) {
            return;
        }
        match &self.settings {
            Some(settings) if self.settings_open => settings.update(cx, |settings, cx| {
                settings.show_page(Page::Shortcuts, window, cx)
            }),
            _ => self.open_settings(Some(Page::Shortcuts), window, cx),
        }
    }

    /// Opens the settings on the page called `name`, as `notifications`. Whether there is one.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn show_settings_page(
        &mut self,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let page = name.map(super::settings::page_named);
        if page == Some(None) {
            return false;
        }
        self.open_settings(page.flatten(), window, cx);
        true
    }

    /// Presses an icon in the open settings. Returns the one that is marked then.
    #[cfg(feature = "test-control")]
    pub(crate) fn choose_icon(
        &mut self,
        icon: &'static crate::app_icon::AppIcon,
        cx: &mut Context<Self>,
    ) -> Option<&'static str> {
        self.settings.as_ref().map(|settings| {
            settings.update(cx, |settings, cx| {
                settings.choose_icon(icon, cx);
                settings.shown_icon(cx)
            })
        })
    }

    /// Opens the settings, on their first page or on `page`.
    fn open_settings(&mut self, page: Option<Page>, window: &mut Window, cx: &mut Context<Self>) {
        // Only device appearance is available before signing in.
        if page.is_some() && !matches!(self.state.read(cx).session, SessionState::LoggedIn { .. }) {
            return;
        }
        if !std::mem::replace(&mut self.settings_open, true) {
            phone::layers_changed();
        }
        self.settings_drop = None;
        crate::components::cover_tooltips(window);
        self.workspace
            .update(cx, |workspace, cx| workspace.set_settings_open(true, cx));
        let settings = match &self.settings {
            Some(existing) => existing.clone(),
            None => {
                let built = Self::new_settings(&self.workspace, window, cx);
                self.settings = Some(built.clone());
                built
            }
        };
        settings.update(cx, |settings, cx| settings.opened(page, window, cx));
        cx.notify();
    }

    /// Closes what lies over the rooms, for one that opens from a notification
    /// or a call.
    pub(crate) fn close_what_covers_rooms(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(cx);
        }
        self.connections = None;
        self.myinstants = None;
        if self.intro.take().is_some() {
            cx.set_global(IntroOpen(false));
        }
        self.workspace
            .update(cx, |workspace, cx| workspace.close_what_covers_rooms(cx));
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.settings_open, false) {
            phone::layers_changed();
        }
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.stop_recording(cx));
            self.drop_settings_later(cx);
        }
        self.workspace
            .update(cx, |workspace, cx| workspace.set_settings_open(false, cx));
        cx.notify();
    }

    /// Follows the link another program opened once the rooms are on screen. The settings make way
    /// for it; the introduction and the dialogs over the rooms are finished first.
    fn follow_outside_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let covered = self.intro.is_some()
            || self.connections.is_some()
            || self.myinstants.is_some()
            || self.workspace.read(cx).in_unfinished_dialog(cx);
        let uncovered = self.workspace_shown && !covered;
        let link = self
            .state
            .update(cx, |state, _| state.take_outside_link(uncovered));
        let Some(link) = link else {
            return;
        };
        if self.settings_open {
            self.close_settings(cx);
        }
        self.workspace.update(cx, |workspace, cx| {
            workspace.open_outside_link(link, window, cx)
        });
    }

    /// Lets the closed settings go once nothing on them is unfinished.
    fn drop_settings_later(&mut self, cx: &mut Context<Self>) {
        self.settings_drop = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(KEEP_SETTINGS).await;
                let gone = this.update(cx, |this, cx| {
                    let unfinished = this
                        .settings
                        .as_ref()
                        .is_some_and(|settings| settings.read(cx).is_unfinished(cx));
                    if !unfinished {
                        this.settings = None;
                    }
                    !unfinished
                });
                if gone.unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    fn new_login(window: &mut Window, cx: &mut Context<Self>) -> Entity<LoginView> {
        let login = cx.new(|cx| LoginView::new(window, cx));
        cx.subscribe_in(
            &login,
            window,
            |this, _, event: &CreateAccount, window, cx| {
                let register = cx.new(|cx| RegisterView::new(&event.homeserver, window, cx));
                cx.subscribe_in(&register, window, |this, _, _: &BackToLogin, window, cx| {
                    this.back_to_login(window, cx);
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
                    this.back_to_login(window, cx);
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
        self.settings = None;
        self.settings_open = false;
        self.myinstants = None;
    }

    fn open_myinstants(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let signed_in = matches!(self.state.read(cx).session, SessionState::LoggedIn { .. });
        if !signed_in || self.myinstants.is_some() {
            return;
        }
        // Closing gives the keyboard back, to the settings for one.
        let before = window.focused(cx);
        let dialog = cx.new(|cx| MyInstantsImport::new(window, cx));
        cx.subscribe_in(
            &dialog,
            window,
            move |this, _, event: &MyInstantsEvent, window, cx| {
                match event {
                    MyInstantsEvent::Close => this.myinstants = None,
                }
                if let Some(before) = &before {
                    before.focus(window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.myinstants = Some(dialog);
        cx.notify();
    }

    fn open_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.proxy.is_some() {
            return;
        }
        // Closing gives the keyboard back, to the settings or the sign-in.
        let before = window.focused(cx);
        let dialog = cx.new(|cx| ProxyDialog::new(window, cx));
        cx.subscribe_in(
            &dialog,
            window,
            move |this, _, closed: &ProxyClosed, window, cx| {
                this.proxy = None;
                if closed.changed && this.state.read(cx).session == SessionState::LoggedOut {
                    // The server may answer now.
                    this.login.update(cx, |login, cx| login.ask_again(cx));
                }
                if let Some(before) = &before {
                    before.focus(window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.proxy = Some(dialog);
        cx.notify();
    }

    fn intro(window: &mut Window, cx: &mut Context<Self>) -> Entity<Intro> {
        let before = window.focused(cx);
        let intro = cx.new(|cx| Intro::new(window, cx));
        cx.subscribe_in(
            &intro,
            window,
            move |this, _, _: &DismissEvent, window, cx| {
                this.intro = None;
                cx.set_global(IntroOpen(false));
                if matches!(this.state.read(cx).session, SessionState::LoggedOut)
                    && this.register.is_none()
                    && this.reset_password.is_none()
                    && !this.settings_open
                {
                    this.login.update(cx, |login, cx| login.focus(window, cx));
                } else if let Some(before) = &before {
                    before.focus(window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        intro
    }

    fn open_connections(&mut self, menu: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.connections.is_some() {
            return;
        }
        let connections = cx.new(|cx| ConnectionsView::new(menu, window, cx));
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
    /// Whether the user sees the rooms: signed in, without the settings or the
    /// introduction over them.
    pub fn shows_rooms(&self, cx: &gpui::App) -> bool {
        let signed_in = matches!(self.state.read(cx).session, SessionState::LoggedIn { .. });
        signed_in && !self.settings_open && self.intro.is_none()
    }

    /// Opens or closes the quick switcher; ignored while signed out or while
    /// the settings are open.
    pub fn toggle_quick_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shows_rooms(cx) {
            self.workspace.update(cx, |workspace, cx| {
                workspace.toggle_quick_search(window, cx)
            });
        }
    }

    /// Opens the message search for what is on screen.
    pub fn find_messages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| workspace.find_messages(window, cx));
    }

    /// Back or forward through where the user has been.
    pub(crate) fn travel(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace
            .update(cx, |workspace, cx| workspace.travel(direction, window, cx));
    }
}

/// A mouse's back and forward buttons. Heard by the window, so that they also
/// work over what keeps the mouse from the root. The browser uses them for its
/// own history, which `browser_back` follows there.
fn history_buttons() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, (), window, _| {
            if cfg!(target_family = "wasm") {
                return;
            }
            window.on_mouse_event(|event: &MouseDownEvent, phase, _, cx| {
                let MouseButton::Navigate(button) = event.button else {
                    return;
                };
                if phase == DispatchPhase::Bubble {
                    let direction = match button {
                        NavigationDirection::Back => Direction::Back,
                        NavigationDirection::Forward => Direction::Forward,
                    };
                    crate::travel(direction, cx);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

impl Render for DiddyRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if crate::preview_shrink::drawn_at(window.scale_factor()) {
            cx.defer(crate::media_budget::decode_again);
        }
        window.set_rem_size(theme::rem_size(theme::text_scale(cx)));
        // Without the workspace's own row, a strip on top still drags the window.
        let mut workspace_shown = false;
        let content = match &self.state.read(cx).session {
            SessionState::LoggedOut => self.sign_in(window, cx),
            SessionState::LoggedIn { user_id, .. } => {
                let state = self.state.read(cx);
                match self
                    .recovery
                    .phase(&state.sync, state.session_expired, Instant::now())
                {
                    Some(phase) => connection_recovery::render(
                        phase,
                        crate::profile_card_model::server_of(user_id).unwrap_or(user_id),
                        cx,
                        cx.listener(|this, _, window, cx| this.retry_connection(window, cx)),
                        cx.listener(|this, _, _, cx| {
                            this.recovery.dismiss();
                            cx.notify();
                        }),
                    ),
                    None => {
                        workspace_shown = true;
                        self.workspace
                            .clone()
                            .cached(StyleRefinement::default().size_full())
                            .into_any_element()
                    }
                }
            }
            SessionState::Restoring => auth::splash(cx).into_any_element(),
        };
        if !workspace_shown {
            crate::chat_player::stop(cx);
        }
        if std::mem::replace(&mut self.workspace_shown, workspace_shown) != workspace_shown
            && workspace_shown
            && self.focus.is_focused(window)
        {
            // Held for it: shortcuts and typing go to the workspace again.
            cx.defer_in(window, |this, window, cx| this.focus_what_shows(window, cx));
        }
        // Whatever a link waits for is drawn when it comes.
        if self.state.read(cx).has_outside_link() {
            cx.defer_in(window, |this, window, cx| {
                this.follow_outside_link(window, cx)
            });
        }
        let narrow = self.state.read(cx).phone;
        // The settings of a phone slide over the rest, which moves aside.
        let settings = self.settings.clone();
        let covering = settings.filter(|_| narrow && self.settings_open);
        let content = match covering {
            Some(settings) => {
                let open = settings.update(cx, |settings, cx| settings.next_frame(window, cx));
                let (_, aside) = crate::phone_model::slide(open);
                let content = behind_screen(content, open >= 1., &mut self.hidden, cx);
                let content = div()
                    .relative()
                    .left(gpui::relative(aside))
                    .size_full()
                    .flex()
                    .child(content);
                // It does not show beside the notch of a phone on its side.
                div()
                    .size_full()
                    .flex()
                    .overflow_hidden()
                    .child(content)
                    .into_any_element()
            }
            None => behind_screen(content, false, &mut self.hidden, cx),
        };
        let drag_strip = (!workspace_shown)
            .then(|| titlebar::row(None, cx))
            .flatten()
            .map(|row| row.absolute().top_0().left_0());
        // What the notch, the home indicator and the keyboard of a phone cover; nothing elsewhere.
        let covered = phone::covered(window);
        // The screens of a phone go to the edges and keep clear of it themselves.
        let (insets, top, bottom) = if narrow {
            let insets = Insets {
                top: covered.top,
                bottom: covered.bottom,
                keyboard: phone::keyboard_shown(window),
            };
            (insets, px(0.), px(0.))
        } else {
            (Insets::default(), covered.top, covered.bottom)
        };
        let outside = Edges {
            top,
            bottom,
            ..covered
        };
        phone::set_insets(insets, outside, narrow, window);
        let incoming_calls = workspace_shown
            .then(|| incoming_call::render(&self.state, cx))
            .flatten();
        let app = div()
            .relative()
            .size_full()
            // A tap beside a field takes the keyboard off the screen.
            .when(narrow, |app| app.track_focus(&self.focus))
            // Elsewhere a click beside a field leaves the focus where it is, so nothing that can
            // be clicked has the handle.
            .when(!narrow, |app| {
                app.child(div().absolute().size_0().track_focus(&self.focus))
            })
            // Otherwise the element around it has the colour already, and a translucent one must
            // not be painted twice.
            .when(narrow, |app| app.bg(theme.window_bg))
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
            .on_action(cx.listener(|this, _: &OpenShortcuts, window, cx| {
                this.open_shortcuts(window, cx);
            }))
            .on_action(cx.listener(|this, _: &VerifySession, window, cx| {
                let security = this.workspace.read(cx).security();
                security.update(cx, |security, cx| security.open_verify(window, cx));
            }))
            .on_action(cx.listener(|this, _: &SetUpRecovery, window, cx| {
                let security = this.workspace.read(cx).security();
                security.update(cx, |security, cx| security.open_setup_recovery(window, cx));
            }))
            .on_action(cx.listener(|this, _: &AskToLogOut, _, cx| {
                let security = this.workspace.read(cx).security();
                security.update(cx, |security, cx| security.request_logout(cx));
            }))
            .on_action(cx.listener(|this, _: &OpenConnections, window, cx| {
                this.open_connections(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenConnectionsMenu, window, cx| {
                this.open_connections(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenIntro, window, cx| {
                this.intro = Some(Self::intro(window, cx));
                cx.set_global(IntroOpen(true));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenMyInstantsImport, window, cx| {
                this.open_myinstants(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenProxy, window, cx| {
                this.open_proxy(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleQuickSearch, window, cx| {
                this.toggle_quick_search(window, cx);
            }))
            // A soundboard key plays its clip wherever the focus is, the
            // settings included, and goes no further.
            .capture_key_down(|event, window, cx| {
                if crate::soundboard_hotkeys::key_down(event, window, cx) {
                    cx.stop_propagation();
                }
            })
            .child(press::follow_touches())
            // First, so its listeners run before any other can stop the event.
            .child(idle::mouse_activity(self.state.clone()))
            .child(history_buttons())
            // Before everything that scrolls.
            .when(narrow, |app| app.child(phone::follow_pans()))
            .child(
                self.backdrop
                    .clone()
                    .cached(StyleRefinement::default().absolute().inset_0()),
            )
            .child(content)
            .children(drag_strip)
            .when_some(
                self.settings_open.then(|| self.settings.clone()).flatten(),
                |el, settings| el.child(settings),
            )
            .when_some(self.connections.clone(), |el, connections| {
                el.child(connections)
            })
            .children(self.myinstants.clone())
            .children(self.proxy.clone())
            .children(self.intro.clone())
            .children(incoming_calls)
            .children(super::settings_notice::render(cx))
            .child(self.toasts.clone())
            .child(phone::long_press_menus())
            .children(crate::native::follow_drawing(cx))
            .when_some(startup_stats::shown_text(cx), |el, text| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(4.))
                        .right(px(8.))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(theme.solid(theme.window_bg).opacity(0.7))
                        .text_size(gpui::rems(11. / 16.))
                        .text_color(theme.muted_foreground)
                        .child(text),
                )
            });
        // Beside the notch of a phone on its side goes on what the screen shows.
        let around = if narrow {
            let state = self.state.read(cx);
            let messages = workspace_shown
                && !self.settings_open
                && state.page.is_none()
                && !state.show_members
                && (state.selected_room().is_some() || state.calls.screen().is_some());
            if messages {
                theme.background
            } else {
                theme.window
            }
        } else {
            theme.window_bg
        };
        // Once the views below have drawn too: a sheet is only known from then on.
        #[cfg(target_family = "wasm")]
        cx.defer_in(window, |this, _, cx| this.follow_back_depth(cx));
        div()
            .size_full()
            .bg(around)
            .pt(top)
            .pr(covered.right)
            .pb(bottom)
            .pl(covered.left)
            .child(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_only_goes_to_what_is_on_the_screen() {
        assert_eq!(keyboard_for(true, false, false), Keyboard::Workspace);
        assert_eq!(keyboard_for(true, true, false), Keyboard::Settings);
        assert_eq!(keyboard_for(false, true, false), Keyboard::Settings);
        // The sign-in and the connection card stand in place of the workspace.
        assert_eq!(keyboard_for(false, false, false), Keyboard::Window);
        // What is under the introduction must not hear what is typed.
        assert_eq!(keyboard_for(true, false, true), Keyboard::Window);
    }
}
