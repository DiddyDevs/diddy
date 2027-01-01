//! The computer wakes from sleep, or the app comes back from the background, where iOS suspends
//! it and a phone's browser freezes the tab. The connections from before are gone, but nothing
//! tells whoever waits for an answer over them: without this the first news would only come when
//! the sync's request times out.

#[cfg(target_family = "wasm")]
use gpui::Window;
use gpui::{App, AppLifecyclePhase};
#[cfg(any(target_family = "wasm", test))]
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

/// A page hidden this long may have been frozen. A browser says nothing of that to the page, so
/// coming back after it counts as waking.
#[cfg(any(target_family = "wasm", test))]
const FROZEN_AFTER: Duration = Duration::from_secs(30);

/// Since when a page is hidden.
#[cfg(any(target_family = "wasm", test))]
#[derive(Debug, Default)]
struct Hidden(Option<SystemTime>);

#[cfg(any(target_family = "wasm", test))]
impl Hidden {
    /// The page is `visible` or not at `now`. Whether it is back after long enough.
    fn is_back(&mut self, visible: bool, now: SystemTime) -> bool {
        if !visible {
            self.0.get_or_insert(now);
            return false;
        }
        self.0.take().is_some_and(|since| {
            now.duration_since(since)
                .is_ok_and(|gone| gone >= FROZEN_AFTER)
        })
    }
}

/// Follows whether the tab of `window` is hidden.
#[cfg(target_family = "wasm")]
pub(crate) fn follow_page(window: &mut Window, cx: &mut App) {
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
    fn a_page_wakes_once_after_being_hidden_for_long() {
        let start = SystemTime::UNIX_EPOCH;
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut hidden = Hidden::default();
        // The start, and a look at another tab.
        assert!(!hidden.is_back(true, at(0)));
        assert!(!hidden.is_back(false, at(10)));
        assert!(!hidden.is_back(true, at(39)));
        // Hidden said twice: counted from the first time.
        assert!(!hidden.is_back(false, at(100)));
        assert!(!hidden.is_back(false, at(125)));
        assert!(hidden.is_back(true, at(130)));
        assert!(!hidden.is_back(true, at(200)));
    }
}
