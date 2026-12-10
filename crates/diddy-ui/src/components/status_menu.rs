//! A presence picker intended to be mounted by the sidebar footer.

use std::time::{Duration, Instant};

use diddy_core::Presence;
use gpui::prelude::*;
use gpui::{Entity, EventEmitter, FontWeight, SharedString, Window, div, px};

use super::{Button, InputEvent, TextInput, h_flex, v_flex};
use crate::theme::ActiveTheme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusMenuEvent {
    PresenceSelected(Presence),
    StatusMessageChanged(String),
    ClearStatus,
    /// "Settings…" was chosen. Linux and Windows have no menu bar to reach
    /// them from, and the shortcut is not discoverable.
    OpenSettings,
    /// "Connections…" was chosen: the account switcher.
    OpenConnections,
}

/// A compact status popover. Its owner handles emitted events and calls Core.
pub struct StatusMenu {
    selected: Presence,
    message: Entity<TextInput>,
}

impl EventEmitter<StatusMenuEvent> for StatusMenu {}

impl StatusMenu {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        selected: Presence,
        status_message: Option<&str>,
    ) -> Self {
        let message = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Set a status message")
                .default_value(status_message.unwrap_or_default())
        });
        cx.subscribe_in(
            &message,
            window,
            |_this, input, event: &InputEvent, _, cx| {
                if *event == InputEvent::Change {
                    let value = input.read(cx).value().to_owned();
                    cx.emit(StatusMenuEvent::StatusMessageChanged(value));
                    cx.notify();
                }
            },
        )
        .detach();
        Self { selected, message }
    }
}

impl Render for StatusMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let options = [
            (Presence::Online, "Online", theme.success),
            (Presence::Idle, "Idle", theme.warning),
            (Presence::DoNotDisturb, "Do Not Disturb", theme.danger),
            (Presence::Invisible, "Invisible", theme.muted_foreground),
        ];
        v_flex()
            .w(px(260.))
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.foreground)
            .shadow_lg()
            .child(
                div()
                    .px_1()
                    .pb_1()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Set your status"),
            )
            .children(options.into_iter().map(|(presence, label, color)| {
                let selected = presence == self.selected;
                h_flex()
                    .id(SharedString::from(format!("presence-{label}")))
                    .h(px(32.))
                    .gap_2()
                    .px_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = presence;
                        cx.emit(StatusMenuEvent::PresenceSelected(presence));
                        cx.notify();
                    }))
                    .child(div().size(px(9.)).rounded_full().bg(color))
                    .child(div().text_sm().child(label))
            }))
            .child(
                div()
                    .mt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Status message"),
            )
            .child(self.message.clone())
            .child(
                Button::new("clear-status", "Clear status")
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.message
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.emit(StatusMenuEvent::ClearStatus);
                    })),
            )
            .child(
                v_flex()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_1()
                    .child(
                        Button::new("open-connections", "Connections…")
                            .ghost()
                            .on_click(
                                cx.listener(|_, _, _, cx| {
                                    cx.emit(StatusMenuEvent::OpenConnections)
                                }),
                            ),
                    )
                    .child(Button::new("open-settings", "Settings…").ghost().on_click(
                        cx.listener(|_, _, _, cx| cx.emit(StatusMenuEvent::OpenSettings)),
                    )),
            )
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
