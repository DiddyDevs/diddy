use std::time::{Duration, Instant};

use diddy_core::SyncState;
use gpui::prelude::*;
use gpui::{AnyElement, App, ClickEvent, Window, div, px};

use super::auth;
use super::connections::OpenConnections;
use crate::assets::MONO_FONT;
use crate::components::{Button, Spinner, h_flex, v_flex};
use crate::theme::{ActiveTheme as _, fs, radius};

/// How long the first sync may take before the card says so.
pub const SLOW_AFTER: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The homeserver does not answer.
    Unreachable,
    /// The first sync is taking longer than it should.
    Slow,
}

impl Phase {
    pub fn heading(self) -> &'static str {
        match self {
            Self::Unreachable => diddy_i18n::t!("Homeserver unreachable"),
            Self::Slow => diddy_i18n::t!("The sync is taking longer"),
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::Unreachable => {
                diddy_i18n::t!(
                    "Diddy gets no answer. The homeserver or your network connection may be unavailable right now."
                )
            }
            Self::Slow => {
                diddy_i18n::t!(
                    "You can wait, try the connection again or open a separate login on another server."
                )
            }
        }
    }

    /// Whether the card shows a spinner: it is still waiting for the server.
    pub fn waiting(self) -> bool {
        self == Self::Slow
    }
}

/// What the app knows about how the connection came up since it was shown:
/// the card only appears until the sync has run once.
#[derive(Clone, Copy, Debug)]
pub struct Recovery {
    since: Instant,
    reached_running: bool,
    dismissed: bool,
}

impl Recovery {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            reached_running: false,
            dismissed: false,
        }
    }

    /// Takes note of the sync state; once it ran, the card is not needed any
    /// more for this session.
    pub fn observe(&mut self, sync: &SyncState) {
        if *sync == SyncState::Running {
            self.reached_running = true;
        }
    }

    /// "Retry": the sync is asked afresh and gets its time again.
    pub fn retry(&mut self, now: Instant) {
        self.since = now;
        self.dismissed = false;
    }

    /// "Continue with the data you have".
    pub fn dismiss(&mut self) {
        self.dismissed = true;
    }

    /// Whether the card is still waiting to be shown or hidden by time.
    pub fn is_waiting(&self) -> bool {
        !self.reached_running && !self.dismissed
    }

    /// The card to show for `sync`, if any. None for an `expired` session: the
    /// server answers, and the way to sign out is in the app behind the card.
    pub fn phase(&self, sync: &SyncState, expired: bool, now: Instant) -> Option<Phase> {
        if expired || !self.is_waiting() {
            return None;
        }
        match sync {
            SyncState::Running => None,
            SyncState::Offline | SyncState::Error(_) => Some(Phase::Unreachable),
            SyncState::Idle => {
                (now.saturating_duration_since(self.since) >= SLOW_AFTER).then_some(Phase::Slow)
            }
        }
    }
}

/// The server a user ID belongs to, as the card names it: the part after the
/// first colon (`@alice:example.org` → `example.org`).
pub fn server_of(user_id: &str) -> &str {
    user_id
        .split_once(':')
        .map_or(user_id, |(_, server)| server)
}

/// The card on the dotted page, for `server`.
pub fn render(
    phase: Phase,
    server: &str,
    cx: &App,
    on_retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_continue: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let content = v_flex()
        .gap(px(12.))
        .child(
            div().flex().justify_center().child(
                h_flex()
                    .max_w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(4.))
                    .rounded(radius::SMALL)
                    .bg(theme.window)
                    .font_family(MONO_FONT)
                    .text_size(fs(13.))
                    .when(phase.waiting(), |el| el.child(Spinner::new().size(px(14.))))
                    .child(div().truncate().child(server.to_owned())),
            ),
        )
        .child(
            div()
                .text_size(fs(14.))
                .line_height(fs(20.))
                .text_center()
                .child(phase.explanation()),
        )
        .child(
            Button::new("recovery-retry", diddy_i18n::t!("Retry"))
                .primary()
                .large()
                .on_click(on_retry),
        )
        .child(
            Button::new(
                "recovery-connections",
                diddy_i18n::t!("Connect another server"),
            )
            .secondary()
            .large()
            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenConnections), cx)),
        )
        .child(
            Button::new(
                "recovery-continue",
                diddy_i18n::t!("Continue with the data you have"),
            )
            .ghost()
            .large()
            .on_click(on_continue),
        )
        .child(
            div()
                .text_size(fs(12.))
                .text_center()
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::t!(
                    "Your account and your local keys are not deleted by this."
                )),
        );
    auth::centred_on_dots(cx, phase.heading(), content).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64, base: Instant) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn nothing_shows_while_the_sync_runs_or_is_young() {
        let start = Instant::now();
        let recovery = Recovery::new(start);
        assert_eq!(
            recovery.phase(&SyncState::Running, false, at(60, start)),
            None
        );
        assert_eq!(recovery.phase(&SyncState::Idle, false, at(0, start)), None);
        assert_eq!(recovery.phase(&SyncState::Idle, false, at(7, start)), None);
    }

    #[test]
    fn a_slow_first_sync_shows_the_card_after_eight_seconds() {
        let start = Instant::now();
        let recovery = Recovery::new(start);
        assert_eq!(
            recovery.phase(&SyncState::Idle, false, at(8, start)),
            Some(Phase::Slow)
        );
        assert!(Phase::Slow.waiting());
    }

    #[test]
    fn an_unreachable_server_shows_the_card_at_once() {
        let start = Instant::now();
        let recovery = Recovery::new(start);
        for sync in [SyncState::Offline, SyncState::Error("timeout".into())] {
            assert_eq!(
                recovery.phase(&sync, false, at(0, start)),
                Some(Phase::Unreachable)
            );
        }
        assert!(!Phase::Unreachable.waiting());
    }

    #[test]
    fn an_expired_session_keeps_the_app_on_screen() {
        let start = Instant::now();
        let recovery = Recovery::new(start);
        for sync in [
            SyncState::Idle,
            SyncState::Offline,
            SyncState::Error("refused".into()),
        ] {
            assert_eq!(recovery.phase(&sync, true, at(60, start)), None);
        }
    }

    #[test]
    fn after_the_first_sync_only_the_strip_is_left() {
        let start = Instant::now();
        let mut recovery = Recovery::new(start);
        recovery.observe(&SyncState::Idle);
        assert!(recovery.is_waiting());
        recovery.observe(&SyncState::Running);
        assert!(!recovery.is_waiting());
        assert_eq!(
            recovery.phase(&SyncState::Offline, false, at(60, start)),
            None
        );
    }

    #[test]
    fn continuing_hides_the_card_and_trying_again_brings_the_wait_back() {
        let start = Instant::now();
        let mut recovery = Recovery::new(start);
        recovery.dismiss();
        assert_eq!(
            recovery.phase(&SyncState::Offline, false, at(1, start)),
            None
        );
        recovery.retry(at(10, start));
        // The sync gets its eight seconds again…
        assert_eq!(recovery.phase(&SyncState::Idle, false, at(17, start)), None);
        assert_eq!(
            recovery.phase(&SyncState::Idle, false, at(18, start)),
            Some(Phase::Slow)
        );
        // …and an unreachable server shows the card again.
        assert_eq!(
            recovery.phase(&SyncState::Offline, false, at(11, start)),
            Some(Phase::Unreachable)
        );
    }

    #[test]
    fn the_server_is_what_follows_the_first_colon() {
        assert_eq!(server_of("@alice:example.org"), "example.org");
        assert_eq!(server_of("@alice:localhost:8008"), "localhost:8008");
        assert_eq!(server_of("alice"), "alice");
    }

    #[test]
    fn the_wording_is_the_previous_clients() {
        assert_eq!(Phase::Unreachable.heading(), "Homeserver unreachable");
        assert_eq!(Phase::Slow.heading(), "The sync is taking longer");
        assert!(
            Phase::Unreachable
                .explanation()
                .starts_with("Diddy gets no answer.")
        );
        assert!(Phase::Slow.explanation().starts_with("You can wait"));
    }
}
