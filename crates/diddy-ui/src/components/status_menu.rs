use web_time::{Duration, Instant};

use diddy_core::{ConnectionProfile, Presence};
use gpui::prelude::*;
use gpui::{
    Div, ElementId, Entity, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, SharedString,
    Stateful, Window, div, px,
};

use super::motion::{self, From};
use super::{
    Avatar, IconButton, InputEvent, TextInput, focus, h_flex, icon, status_icon, unread_badge,
    v_flex,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::{ActiveTheme, Theme, font_size, fs, radius};
use diddy_i18n::{t, t_mark};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusMenuEvent {
    PresenceSelected(Presence),
    StatusMessageChanged(String),
    ClearStatus,
    /// "Settings" was chosen. Linux and Windows have no menu bar to reach
    /// them from, and the shortcut is not discoverable.
    OpenSettings,
    /// "Add an account or server …" was chosen: the connections dialog.
    OpenConnections,
    /// Another account of the list was chosen.
    SwitchAccount(String),
    /// Escape, or Enter in the status message field.
    Close,
}

const MENU_WIDTH: f32 = 300.;

/// One status of the list.
pub struct StatusOption {
    pub presence: Presence,
    pub label: &'static str,
    /// What the narrow user panel shows, where "Do Not Disturb" did not fit.
    pub short: &'static str,
    pub description: Option<&'static str>,
}

pub const STATUS_OPTIONS: [StatusOption; 4] = [
    StatusOption {
        presence: Presence::Online,
        label: t_mark!("Online"),
        short: t_mark!("Online"),
        description: None,
    },
    StatusOption {
        presence: Presence::Idle,
        label: t_mark!("Idle"),
        short: t_mark!("Idle"),
        description: None,
    },
    StatusOption {
        presence: Presence::DoNotDisturb,
        label: t_mark!("Do Not Disturb"),
        short: t_mark!("Busy"),
        description: Some(t_mark!(
            "Mutes sounds and notifications. Unread badges stay."
        )),
    },
    StatusOption {
        presence: Presence::Invisible,
        label: t_mark!("Invisible"),
        short: t_mark!("Invisible"),
        description: None,
    },
];

fn option(presence: Presence) -> &'static StatusOption {
    STATUS_OPTIONS
        .iter()
        .find(|option| option.presence == presence)
        .unwrap_or(&STATUS_OPTIONS[0])
}

/// The second line of the user panel: the status message if there is one,
/// otherwise the short name of the status ("Busy" for do not disturb).
pub fn panel_status(presence: Presence, message: Option<&str>) -> String {
    match message.map(str::trim) {
        Some(message) if !message.is_empty() => message.to_owned(),
        _ => diddy_i18n::text(option(presence).short).to_owned(),
    }
}

/// The line under the name in the menu: "@user:server · server", the server
/// as the account list shows it, or the Matrix ID's own server until the list
/// has loaded.
pub fn account_subtitle(user_id: &str, server: Option<&str>) -> String {
    let server = server
        .map(|server| {
            server
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches('/')
        })
        .filter(|server| !server.is_empty())
        .or_else(|| user_id.split_once(':').map(|(_, server)| server))
        .unwrap_or_default();
    if server.is_empty() {
        user_id.to_owned()
    } else {
        format!("{user_id} · {server}")
    }
}

/// Who the menu belongs to.
pub struct Account {
    pub user_id: String,
    pub name: String,
    pub avatar: Option<String>,
}

/// The account menu. Its owner handles the emitted events and calls Core.
pub struct StatusMenu {
    selected: Presence,
    message: Entity<TextInput>,
    account: Account,
    /// `None` while loading.
    accounts: Option<Vec<ConnectionProfile>>,
    accounts_failed: bool,
    focus: FocusHandle,
}

impl EventEmitter<StatusMenuEvent> for StatusMenu {}

impl StatusMenu {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        account: Account,
        selected: Presence,
        status_message: Option<&str>,
    ) -> Self {
        let message = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Prose)
                .placeholder(t!("Set a status message"))
                .default_value(status_message.unwrap_or_default())
        });
        cx.subscribe_in(
            &message,
            window,
            |_this, input, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    let value = input.read(cx).value().to_owned();
                    cx.emit(StatusMenuEvent::StatusMessageChanged(value));
                    cx.notify();
                }
                InputEvent::PressEnter { .. } | InputEvent::PressEscape => {
                    cx.emit(StatusMenuEvent::Close)
                }
                _ => {}
            },
        )
        .detach();
        let list = AppState::global(cx).read(cx).core().connection_profiles();
        cx.spawn(async move |this, cx| {
            let result = list.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(profiles) => this.accounts = Some(profiles),
                    Err(err) => {
                        tracing::warn!("listing the accounts failed: {err:#}");
                        this.accounts = Some(Vec::new());
                        this.accounts_failed = true;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            selected,
            message,
            account,
            accounts: None,
            accounts_failed: false,
            focus,
        }
    }

    fn render_header(&self, theme: &Theme) -> impl IntoElement {
        let server = self
            .accounts
            .iter()
            .flatten()
            .find(|profile| profile.current)
            .map(|profile| profile.server.as_str());
        h_flex()
            .p(px(8.))
            .gap(px(12.))
            .child(
                Avatar::new(self.account.name.clone())
                    .seed(self.account.user_id.clone())
                    .image(self.account.avatar.clone())
                    .size(px(40.)),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::BODY))
                            .line_height(fs(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.account.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::CAPTION))
                            .line_height(fs(16.))
                            .text_color(theme.muted_foreground)
                            .child(account_subtitle(&self.account.user_id, server)),
                    ),
            )
    }

    fn render_options(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap(px(1.))
            .children(STATUS_OPTIONS.iter().map(|option| {
                let presence = option.presence;
                let selected = presence == self.selected;
                menu_row(
                    ElementId::Name(format!("presence-{}", option.label).into()),
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = presence;
                    cx.emit(StatusMenuEvent::PresenceSelected(presence));
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(18.))
                        .flex()
                        .flex_none()
                        .justify_center()
                        .child(status_icon(presence, px(12.))),
                )
                .child(two_lines(
                    diddy_i18n::text(option.label),
                    option.description.map(diddy_i18n::text),
                    theme,
                ))
                .children(selected.then(|| icon(Icon::Check, px(16.)).color(theme.primary)))
            }))
    }

    fn render_message(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_message = !self.message.read(cx).value().is_empty();
        h_flex()
            .p(px(4.))
            .gap(px(4.))
            .child(div().flex_1().min_w_0().child(self.message.clone()))
            .when(has_message, |el| {
                el.child(
                    IconButton::new("clear-status", Icon::Cross, t!("Clear status")).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.message
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            cx.emit(StatusMenuEvent::ClearStatus);
                            cx.notify();
                        }),
                    ),
                )
            })
    }

    fn render_accounts(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let state = AppState::global(cx);
        let rows = self.accounts.iter().flatten().map(|profile| {
            let id = profile.id.clone();
            let current = profile.current;
            // Accounts in the background count their unread here (#67).
            let unread = state
                .read(cx)
                .account_unread(&profile.id)
                .filter(|unread| !current && !unread.is_empty());
            let row_id = ElementId::Name(format!("account-{}", profile.id).into());
            menu_row(row_id, theme)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(if current {
                        StatusMenuEvent::Close
                    } else {
                        StatusMenuEvent::SwitchAccount(id.clone())
                    })
                }))
                .child(
                    icon(Icon::User, px(18.))
                        .filled(current)
                        .color(theme.foreground.opacity(0.8)),
                )
                .child(two_lines(
                    profile.name.clone(),
                    Some(crate::views::connection_hint(profile)),
                    theme,
                ))
                .children(unread.map(|unread| {
                    unread_badge(
                        Some(crate::rail::badge_label(unread.notifications).into()),
                        unread.highlights > 0,
                        theme,
                    )
                }))
                .children(current.then(|| icon(Icon::Check, px(16.)).color(theme.primary)))
        });
        v_flex()
            .gap(px(1.))
            .children(rows)
            .when(self.accounts_failed, |el| {
                el.child(
                    div()
                        .p(px(8.))
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.danger)
                        .child(t!(
                            "The connection list could not be loaded. Your account is unchanged."
                        )),
                )
            })
    }
}

/// A row in the look of [`ContextMenu`](super::ContextMenu)'s.
fn menu_row(id: impl Into<ElementId>, theme: &Theme) -> Stateful<Div> {
    let (hover, pressed) = (theme.list_hover, theme.ghost_active);
    let row = h_flex()
        .id(id)
        .w_full()
        .min_h(fs(32.))
        .px(px(8.))
        .py(px(4.))
        .gap(px(10.))
        .rounded(radius::SMALL)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .active(move |el| el.bg(pressed));
    focus::control(row, theme)
}

/// A row's label, with a quiet line of explanation under it.
fn two_lines(
    label: impl Into<SharedString>,
    detail: Option<impl Into<SharedString>>,
    theme: &Theme,
) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(div().truncate().line_height(fs(18.)).child(label.into()))
        .children(detail.map(|detail| {
            div()
                .text_size(fs(font_size::CAPTION))
                .line_height(fs(16.))
                .text_color(theme.muted_foreground)
                .child(detail.into())
        }))
}

fn action_row(id: &'static str, glyph: Icon, label: &'static str, theme: &Theme) -> Stateful<Div> {
    menu_row(id, theme)
        .child(icon(glyph, px(18.)).color(theme.foreground.opacity(0.8)))
        .child(div().flex_1().min_w_0().truncate().child(label))
}

impl Render for StatusMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let group = || v_flex().p(px(5.)).gap(px(1.));
        let hairline = || div().h(px(1.)).flex_none().bg(theme.border);
        let menu = v_flex()
            .id("status-menu")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(StatusMenuEvent::Close);
                }
            }))
            .occlude()
            .w(px(MENU_WIDTH))
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.rim)
            .bg(theme.menu)
            .text_color(theme.foreground)
            .text_size(fs(font_size::BODY))
            .shadow(theme.shadow_2())
            .child(group().child(self.render_header(&theme)))
            .child(hairline())
            .child(
                group()
                    .child(self.render_message(cx))
                    .child(self.render_options(&theme, cx)),
            )
            .child(hairline())
            .child(
                group().child(self.render_accounts(&theme, cx)).child(
                    action_row(
                        "open-connections",
                        Icon::Plus,
                        t!("Add an account or server …"),
                        &theme,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(StatusMenuEvent::OpenConnections))),
                ),
            )
            .child(hairline())
            .child(
                group().child(
                    action_row("open-settings", Icon::Setting, t!("Settings"), &theme).on_click(
                        cx.listener(|_, _, _, cx| cx.emit(StatusMenuEvent::OpenSettings)),
                    ),
                ),
            );
        motion::appear(menu, "status-menu-appears", motion::QUICK, From::Below)
    }
}

/// Tracks inactivity and which idle state the core was last told about.
///
/// Call [`record_input`](Self::record_input) for each input event Diddy gets,
/// [`set_system_idle`](Self::set_system_idle) with what the operating system
/// says about input anywhere, then [`report`](Self::report) after input and on
/// a timer; it returns a value only when `Core::set_idle` needs to be called.
///
/// With a system source, the system decides: it has seen every input Diddy
/// has, and more. Only input to Diddy after the last system answer overrides
/// it, so the return to online is immediate. Without a source, Diddy's own
/// input and the timeout decide.
#[derive(Clone, Debug)]
pub struct IdleTracker {
    timeout: Duration,
    last_input: Instant,
    /// What `report` last returned. `false` while signed out, because the core
    /// starts every session as active.
    reported: bool,
    /// What the operating system last said: `Some(true)` when the whole
    /// computer has been without input for the timeout. `None` when it cannot
    /// say.
    system_idle: Option<bool>,
    /// Whether Diddy got input after `system_idle` was read, which makes that
    /// answer out of date.
    input_since_system: bool,
}

impl IdleTracker {
    pub fn new(timeout: Duration, now: Instant) -> Self {
        Self {
            timeout,
            last_input: now,
            reported: false,
            system_idle: None,
            input_since_system: false,
        }
    }

    /// Records the answer of the system-wide idle source.
    pub fn set_system_idle(&mut self, idle: Option<bool>) {
        self.system_idle = idle;
        self.input_since_system = false;
    }

    pub fn record_input(&mut self, now: Instant) {
        self.last_input = now;
        self.input_since_system = true;
    }

    /// The new idle state, if it differs from what was last reported. Nothing
    /// is reported while signed out; a user who is already away when the
    /// session starts is reported on the first call after it.
    pub fn report(&mut self, now: Instant, signed_in: bool) -> Option<bool> {
        if !signed_in {
            self.reported = false;
            return None;
        }
        let idle = match self.system_idle {
            Some(system_idle) => system_idle && !self.input_since_system,
            None => now.saturating_duration_since(self.last_input) >= self.timeout,
        };
        (idle != self.reported).then(|| {
            self.reported = idle;
            idle
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_keep_the_previous_clients_order_and_wording() {
        let labels: Vec<_> = STATUS_OPTIONS.iter().map(|option| option.label).collect();
        assert_eq!(labels, ["Online", "Idle", "Do Not Disturb", "Invisible"]);
        let described: Vec<_> = STATUS_OPTIONS
            .iter()
            .filter_map(|option| option.description)
            .collect();
        assert_eq!(
            described,
            ["Mutes sounds and notifications. Unread badges stay."]
        );
    }

    #[test]
    fn the_panel_shows_the_message_or_the_short_status() {
        assert_eq!(panel_status(Presence::DoNotDisturb, None), "Busy");
        assert_eq!(panel_status(Presence::Online, Some("  ")), "Online");
        assert_eq!(panel_status(Presence::Invisible, None), "Invisible");
        assert_eq!(panel_status(Presence::Idle, Some(" At lunch ")), "At lunch");
    }

    #[test]
    fn the_subtitle_names_the_server() {
        assert_eq!(
            account_subtitle("@ava:example.org", Some("https://matrix.example.org/")),
            "@ava:example.org · matrix.example.org"
        );
        assert_eq!(
            account_subtitle("@ava:localhost", Some("")),
            "@ava:localhost · localhost"
        );
        assert_eq!(
            account_subtitle("@ava:localhost", None),
            "@ava:localhost · localhost"
        );
        assert_eq!(account_subtitle("ava", None), "ava");
    }

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn at(start: Instant, secs: u64) -> Instant {
        start + Duration::from_secs(secs)
    }

    #[test]
    fn idle_is_reported_only_on_transitions() {
        let start = Instant::now();
        let mut tracker = IdleTracker::new(TIMEOUT, start);
        assert_eq!(tracker.report(at(start, 4), true), None);
        assert_eq!(tracker.report(at(start, 5), true), Some(true));
        assert_eq!(tracker.report(at(start, 8), true), None);

        tracker.record_input(at(start, 9));
        assert_eq!(tracker.report(at(start, 9), true), Some(false));
        tracker.record_input(at(start, 10));
        assert_eq!(tracker.report(at(start, 10), true), None);

        assert_eq!(tracker.report(at(start, 14), true), None);
        assert_eq!(tracker.report(at(start, 15), true), Some(true));
    }

    #[test]
    fn input_in_other_applications_keeps_the_user_present() {
        let start = Instant::now();
        let mut tracker = IdleTracker::new(TIMEOUT, start);
        // Diddy sees nothing, but the system saw input a moment ago.
        tracker.set_system_idle(Some(false));
        assert_eq!(tracker.report(at(start, 20), true), None);
        // The system says so too: away.
        tracker.set_system_idle(Some(true));
        assert_eq!(tracker.report(at(start, 21), true), Some(true));
        // Typing in another application brings the user back.
        tracker.set_system_idle(Some(false));
        assert_eq!(tracker.report(at(start, 22), true), Some(false));
    }

    #[test]
    fn input_to_diddy_wins_over_a_stale_system_answer() {
        let start = Instant::now();
        let mut tracker = IdleTracker::new(TIMEOUT, start);
        tracker.set_system_idle(Some(true));
        assert_eq!(tracker.report(at(start, 6), true), Some(true));
        tracker.record_input(at(start, 7));
        assert_eq!(tracker.report(at(start, 7), true), Some(false));
    }

    #[test]
    fn without_a_system_source_only_diddys_input_counts() {
        let start = Instant::now();
        let mut tracker = IdleTracker::new(TIMEOUT, start);
        tracker.set_system_idle(None);
        assert_eq!(tracker.report(at(start, 5), true), Some(true));
    }

    #[test]
    fn a_user_who_is_away_when_the_app_starts_is_idle_at_once() {
        let start = Instant::now();
        let mut tracker = IdleTracker::new(TIMEOUT, start);
        // Starting the app is not input: the system knows nobody was there.
        tracker.set_system_idle(Some(true));
        assert_eq!(tracker.report(start, true), Some(true));
        // Input brings them back; the next system answer agrees.
        tracker.record_input(at(start, 1));
        assert_eq!(tracker.report(at(start, 1), true), Some(false));
        tracker.set_system_idle(Some(false));
        assert_eq!(tracker.report(at(start, 2), true), None);
        tracker.set_system_idle(Some(true));
        assert_eq!(tracker.report(at(start, 3), true), Some(true));
    }

    #[test]
    fn nothing_is_reported_while_signed_out() {
        let start = Instant::now();
        let mut tracker = IdleTracker::new(TIMEOUT, start);
        assert_eq!(tracker.report(at(start, 60), false), None);
        // Still away when the session starts.
        assert_eq!(tracker.report(at(start, 61), true), Some(true));

        // Signing out forgets what the old session was told: the next one
        // starts active, so coming back needs no report.
        assert_eq!(tracker.report(at(start, 62), false), None);
        tracker.record_input(at(start, 63));
        assert_eq!(tracker.report(at(start, 63), true), None);
    }
}
