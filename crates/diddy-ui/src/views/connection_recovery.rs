//! The card that replaces the app while the homeserver cannot be reached or
//! the first sync stalls, as the previous client's `ConnectionRecovery`:
//! what is wrong, the server, and "Try again", "Connect another server" and
//! "Continue with the data you have". Once the sync has run, a lost
//! connection only shows the strip across the top (see `sync_banner`).

use std::time::{Duration, Instant};

use diddy_core::SyncState;
use gpui::prelude::*;
use gpui::{AnyElement, App, ClickEvent, Div, FontWeight, Stateful, Window, div, px};

use super::auth;
use super::connections::OpenConnections;
use crate::assets::MONO_FONT;
use crate::components::{Spinner, h_flex, v_flex};
use crate::theme::ActiveTheme as _;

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
    /// The previous client's `common.connectionRecovery` wording.
    pub fn heading(self) -> &'static str {
        match self {
            Self::Unreachable => "Homeserver unreachable",
            Self::Slow => "The sync is taking longer",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::Unreachable => {
                "Diddy gets no answer. The homeserver or your network connection may be \
                 unavailable right now."
            }
            Self::Slow => {
                "You can wait, try the connection again or open a separate login on another \
                 server."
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

    /// "Try again": the sync is asked afresh and gets its time again.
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

    /// The card to show for `sync`, if any.
    pub fn phase(&self, sync: &SyncState, now: Instant) -> Option<Phase> {
        if !self.is_waiting() {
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

/// How a button of the card looks.
#[derive(Clone, Copy)]
enum Look {
    Primary,
    Soft,
    Quiet,
}

fn pill(
    cx: &App,
    id: &'static str,
    label: &'static str,
    look: Look,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (fill, hover, text) = match look {
        Look::Primary => (
            Some(theme.primary),
            theme.primary_hover,
            theme.primary_foreground,
        ),
        Look::Soft => (
            Some(theme.secondary),
            theme.secondary_hover,
            theme.foreground,
        ),
        Look::Quiet => (None, theme.ghost_hover, theme.foreground),
    };
    div()
        .id(id)
        .h(px(36.))
        .px(px(18.))
        .flex()
        .items_center()
        .rounded_full()
        .text_size(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(text)
        .cursor_pointer()
        .when_some(fill, |el, fill| el.bg(fill))
        .hover(move |el| el.bg(hover))
        .child(label)
        .on_click(on_click)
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
    let card = v_flex()
        .w(px(640.))
        .max_w_full()
        .p(px(28.))
        .gap(px(20.))
        .rounded(px(20.))
        .border_1()
        .border_color(theme.card_line)
        .bg(theme.background)
        .text_color(theme.foreground)
        .child(
            h_flex()
                .gap(px(12.))
                .when(phase.waiting(), |el| el.child(Spinner::new().size(px(24.))))
                .child(
                    div()
                        .text_size(px(20.))
                        .line_height(px(28.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(phase.heading()),
                ),
        )
        .child(
            div()
                .px(px(16.))
                .py(px(12.))
                .rounded(px(8.))
                .bg(theme.window)
                .font_family(MONO_FONT)
                .text_size(px(14.))
                .child(server.to_owned()),
        )
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(20.))
                .child(phase.explanation()),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap(px(10.))
                .child(pill(
                    cx,
                    "recovery-retry",
                    "Try again",
                    Look::Primary,
                    on_retry,
                ))
                .child(pill(
                    cx,
                    "recovery-connections",
                    "Connect another server",
                    Look::Soft,
                    |_, window, cx| window.dispatch_action(Box::new(OpenConnections), cx),
                ))
                .child(pill(
                    cx,
                    "recovery-continue",
                    "Continue with the data you have",
                    Look::Quiet,
                    on_continue,
                )),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child("Your account and your local keys are not deleted by this."),
        );
    auth::centred_on_dots(cx, card).into_any_element()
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
        assert_eq!(recovery.phase(&SyncState::Running, at(60, start)), None);
        assert_eq!(recovery.phase(&SyncState::Idle, at(0, start)), None);
        assert_eq!(recovery.phase(&SyncState::Idle, at(7, start)), None);
    }

    #[test]
    fn a_slow_first_sync_shows_the_card_after_eight_seconds() {
        let start = Instant::now();
        let recovery = Recovery::new(start);
        assert_eq!(
            recovery.phase(&SyncState::Idle, at(8, start)),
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
                recovery.phase(&sync, at(0, start)),
                Some(Phase::Unreachable)
            );
        }
        assert!(!Phase::Unreachable.waiting());
    }

    #[test]
    fn after_the_first_sync_only_the_strip_is_left() {
        let start = Instant::now();
        let mut recovery = Recovery::new(start);
        recovery.observe(&SyncState::Idle);
        assert!(recovery.is_waiting());
        recovery.observe(&SyncState::Running);
        assert!(!recovery.is_waiting());
        assert_eq!(recovery.phase(&SyncState::Offline, at(60, start)), None);
    }

    #[test]
    fn continuing_hides_the_card_and_trying_again_brings_the_wait_back() {
        let start = Instant::now();
        let mut recovery = Recovery::new(start);
        recovery.dismiss();
        assert_eq!(recovery.phase(&SyncState::Offline, at(1, start)), None);
        recovery.retry(at(10, start));
        // The sync gets its eight seconds again…
        assert_eq!(recovery.phase(&SyncState::Idle, at(17, start)), None);
        assert_eq!(
            recovery.phase(&SyncState::Idle, at(18, start)),
            Some(Phase::Slow)
        );
        // …and an unreachable server shows the card again.
        assert_eq!(
            recovery.phase(&SyncState::Offline, at(11, start)),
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
