//! The computer wakes from sleep, or the app comes back from the background, where iOS suspends
//! it. The connections from before are gone, but nothing tells whoever waits for an answer over
//! them: without this the first news would only come when the sync's request times out.

use gpui::{App, AppLifecyclePhase};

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
}
