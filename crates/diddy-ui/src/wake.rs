//! The computer wakes from sleep, or the app comes back from the background, where iOS suspends
//! it. The connections from before are gone, but nothing tells whoever waits for an answer over
//! them: without this the first news would only come when the sync's request times out.
//!
//! A browser tells of no sleep. There it is the network that is back, which GPUI reports as a
//! wake, and a tab that is shown again.

use gpui::{App, AppLifecyclePhase, Window};
use web_time::{Duration, SystemTime};

use crate::state::AppState;

/// Whether a phone app is in the background, where the system may suspend it.
#[derive(Debug, Default)]
struct Away(bool);

impl Away {
    /// The app enters `phase`. Whether it was away before: starting it goes through the same
    /// phases as coming back.
    fn is_back(&mut self, phase: AppLifecyclePhase) -> bool {
        match phase {
            AppLifecyclePhase::Background | AppLifecyclePhase::Disconnected => {
                self.0 = true;
                false
            }
            AppLifecyclePhase::Foreground | AppLifecyclePhase::Active => {
                std::mem::take(&mut self.0)
            }
            AppLifecyclePhase::Inactive => false,
        }
    }
}

/// A tab that was hidden for longer than this may have been frozen, or the computer asleep.
const HIDDEN_LONG: Duration = Duration::from_secs(60);

/// Since when a browser tab is hidden, by the clock on the wall: others stand still in a sleep.
#[derive(Debug, Default)]
struct Hidden(Option<SystemTime>);

impl Hidden {
    /// The tab is `visible` or not from `now` on. Whether it is back after a long time.
    fn is_back(&mut self, visible: bool, now: SystemTime) -> bool {
        if !visible {
            self.0.get_or_insert(now);
            return false;
        }
        self.0
            .take()
            .and_then(|since| now.duration_since(since).ok())
            .is_some_and(|hidden| hidden > HIDDEN_LONG)
    }
}

/// Follows whether the browser tab of `window` is hidden. Elsewhere the system tells of a wake,
/// and a hidden window stays connected.
pub(crate) fn follow_tab(window: &Window) {
    if !cfg!(target_family = "wasm") {
        return;
    }
    let mut hidden = Hidden::default();
    window
        .observe_window_visibility(move |visibility, _, cx| {
            if hidden.is_back(visibility.is_visible(), SystemTime::now()) {
                woke(cx);
            }
        })
        .detach();
}

pub(crate) fn init(cx: &mut App) {
    cx.on_system_wake(woke).detach();
    let mut away = Away::default();
    cx.on_app_lifecycle(move |phase, cx| {
        if away.is_back(phase) {
            woke(cx);
        }
    })
    .detach();
}

pub(crate) fn woke(cx: &mut App) {
    AppState::global(cx).read(cx).woke();
}

#[cfg(test)]
mod tests {
    use super::*;
    use AppLifecyclePhase::*;

    #[test]
    fn only_coming_back_from_the_background_counts_and_once() {
        let mut away = Away::default();
        let mut back = |phase| away.is_back(phase);
        // The start.
        assert!(!back(Foreground) && !back(Active));
        // A call or the control centre over the app does not suspend it.
        assert!(!back(Inactive) && !back(Active));
        assert!(!back(Inactive) && !back(Background));
        assert!(back(Foreground) && !back(Active));
    }

    #[test]
    fn a_tab_is_back_only_after_a_long_time_and_once() {
        let at = |seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
        let mut hidden = Hidden::default();
        // Shown from the start.
        assert!(!hidden.is_back(true, at(1000)));
        assert!(!hidden.is_back(false, at(2000)));
        assert!(!hidden.is_back(true, at(2060)));
        // Said twice.
        assert!(!hidden.is_back(false, at(3000)));
        assert!(!hidden.is_back(false, at(3050)));
        assert!(hidden.is_back(true, at(3061)));
        assert!(!hidden.is_back(true, at(4000)));
        // The clock was put back.
        assert!(!hidden.is_back(false, at(5000)));
        assert!(!hidden.is_back(true, at(100)));
    }
}
