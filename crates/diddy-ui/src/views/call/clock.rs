//! How long we have been in the call. Kept apart from [`CallUiState`], whose
//! model check counts states and would never end with a clock in them.
//!
//! [`CallUiState`]: crate::call_state::CallUiState

use std::time::{Duration, Instant};

use diddy_core::{CallSessionView, CallStatus};
use gpui::{App, Global, IntoElement, RenderOnce, Window, div, prelude::*};

use crate::audio_model::clock;

/// The call that is up and when it came up.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct CallSince(Option<(String, Instant)>);

impl Global for CallSince {}

impl CallSince {
    /// Reconnecting does not start the clock again; another room does.
    fn next(&self, session: Option<&CallSessionView>, now: Instant) -> Self {
        let Some(session) = session else {
            return Self(None);
        };
        let running = self.0.as_ref().filter(|(room, _)| *room == session.room_id);
        Self(match (&session.status, running) {
            (CallStatus::Connected | CallStatus::Reconnecting, Some(running)) => {
                Some(running.clone())
            }
            (CallStatus::Connected, None) => Some((session.room_id.clone(), now)),
            _ => None,
        })
    }
}

/// Notes what the call does now.
pub(super) fn follow(session: Option<&CallSessionView>, cx: &mut App) {
    let since = cx.try_global::<CallSince>().cloned().unwrap_or_default();
    let next = since.next(session, Instant::now());
    if next != since {
        cx.set_global(next);
    }
}

/// The time since the call came up, counting; nothing before that.
#[derive(IntoElement)]
pub(super) struct CallClock;

impl RenderOnce for CallClock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Redraws the view around it once a second, while it is shown.
        window.use_keyed_state("call-clock", cx, |_, cx| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_: &mut (), cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
            .detach();
        });
        let since = cx
            .try_global::<CallSince>()
            .and_then(|since| since.0.as_ref())
            .map(|(_, at)| at.elapsed());
        div()
            .flex_none()
            .children(since.map(|time| clock(Duration::from_secs(time.as_secs()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_state::tests::session;

    #[test]
    fn the_clock_runs_from_the_first_connection() {
        let start = Instant::now();
        let later = start + Duration::from_secs(30);
        let at = |status| session("!a:x", status);
        let since = CallSince::default();
        assert_eq!(since.next(Some(&at(CallStatus::Ringing)), start).0, None);
        let up = since.next(Some(&at(CallStatus::Connected)), start);
        assert_eq!(up.0, Some(("!a:x".into(), start)));
        assert_eq!(up.next(Some(&at(CallStatus::Reconnecting)), later), up);
        assert_eq!(up.next(Some(&at(CallStatus::Connected)), later), up);
        let other = up.next(Some(&session("!b:x", CallStatus::Connected)), later);
        assert_eq!(other.0, Some(("!b:x".into(), later)));
        assert_eq!(up.next(None, later).0, None);
    }
}
