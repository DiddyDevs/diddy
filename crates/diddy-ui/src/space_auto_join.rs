//! Runs "Auto-Join Rooms" for the spaces it is on for: a few seconds after the
//! start, shortly after a space changed, and every ten minutes as a safety net.
//! Most runs only read the store; `diddy_core::space_join` knows when the
//! server has to be asked.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use diddy_core::space_join::StopSignal;
use diddy_core::{CoreEvent, SessionState};
use gpui::{Context, Entity};

use crate::list_menu;
use crate::settings as prefs;
use crate::state::AppState;

/// Waits for more `m.space.child` events before a run, as a new room usually
/// brings several.
const SETTLE: Duration = Duration::from_secs(2);
const FIRST_RUN: Duration = Duration::from_secs(3);
const RECHECK: Duration = Duration::from_secs(10 * 60);

/// The runs under way, at most one per space.
#[derive(Default)]
struct Runs {
    by_space: HashMap<String, (u64, StopSignal)>,
    /// Spaces asked for again during their run.
    again: HashSet<String>,
    last: u64,
}

/// What is left to do when a run is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    /// It was stopped: its result does not count, even when auto-join is on
    /// again by now.
    Stopped,
    Done,
    /// Something changed after it had read the store.
    RunAgain,
}

impl Runs {
    /// Starts a run for `space_id`, unless one is under way: its number, and
    /// the signal that stops it. One that is under way is followed by another.
    fn start(&mut self, space_id: &str) -> Option<(u64, StopSignal)> {
        if self.by_space.contains_key(space_id) {
            self.again.insert(space_id.to_owned());
            return None;
        }
        self.last += 1;
        let run = (self.last, StopSignal::default());
        self.by_space.insert(space_id.to_owned(), run.clone());
        Some(run)
    }

    /// Stops the run of `space_id`. The next one may start right away.
    fn stop(&mut self, space_id: &str) {
        if let Some((_, signal)) = self.by_space.remove(space_id) {
            signal.stop();
        }
        self.again.remove(space_id);
    }

    /// Run `number` of `space_id` is over.
    fn finish(&mut self, space_id: &str, number: u64) -> Over {
        let current = self
            .by_space
            .get(space_id)
            .is_some_and(|(running, _)| *running == number);
        if !current {
            return Over::Stopped;
        }
        self.by_space.remove(space_id);
        if self.again.remove(space_id) {
            Over::RunAgain
        } else {
            Over::Done
        }
    }
}

pub struct SpaceAutoJoin {
    state: Entity<AppState>,
    runs: Runs,
    /// [`SETTLE`] is passing before a run.
    settling: bool,
    /// Spaces that had auto-join on at the last settings change.
    enabled: Vec<String>,
}

impl SpaceAutoJoin {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
            if matches!(event, CoreEvent::SpaceChildChanged { .. }) {
                this.settle(cx);
            }
        })
        .detach();
        cx.observe(&prefs::store(cx), |this, store, cx| {
            let now: Vec<String> = store
                .read(cx)
                .settings()
                .auto_join_spaces
                .keys()
                .cloned()
                .collect();
            for space_id in list_menu::no_longer_auto_joined(&this.enabled, &now) {
                this.runs.stop(&space_id);
            }
            for space_id in list_menu::newly_auto_joined(&this.enabled, &now) {
                this.run(space_id, cx);
            }
            this.enabled = now;
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let mut wait = FIRST_RUN;
            loop {
                cx.background_executor().timer(wait).await;
                wait = RECHECK;
                let Ok(()) = this.update(cx, |this, cx| this.run_all(cx)) else {
                    break;
                };
            }
        })
        .detach();
        Self {
            state,
            runs: Runs::default(),
            settling: false,
            enabled: prefs::get(cx)
                .auto_join_spaces
                .clone()
                .into_keys()
                .collect(),
        }
    }

    fn run_all(&mut self, cx: &mut Context<Self>) {
        for space_id in prefs::get(cx).auto_join_spaces.clone().into_keys() {
            self.run(space_id, cx);
        }
    }

    /// A space changed. It may be any sub-space of one with auto-join on.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.settling || prefs::get(cx).auto_join_spaces.is_empty() {
            return;
        }
        self.settling = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |this, cx| {
                this.settling = false;
                this.run_all(cx);
            })
            .ok();
        })
        .detach();
    }

    fn run(&mut self, space_id: String, cx: &mut Context<Self>) {
        let Some(seen) = prefs::get(cx).auto_join_spaces.get(&space_id).cloned() else {
            return;
        };
        let signed_in = matches!(self.state.read(cx).session, SessionState::LoggedIn { .. });
        if !signed_in {
            return;
        }
        let Some((number, stop)) = self.runs.start(&space_id) else {
            return;
        };
        let request = self
            .state
            .read(cx)
            .core()
            .auto_join_space(space_id.clone(), seen, stop);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let over = this.runs.finish(&space_id, number);
                if over == Over::Stopped {
                    return;
                }
                match result {
                    Ok(Some(next)) => {
                        // Only on change: every write saves and redraws.
                        let unchanged = prefs::get(cx)
                            .auto_join_spaces
                            .get(&space_id)
                            .is_none_or(|seen| *seen == next);
                        if !unchanged {
                            prefs::edit(cx, |settings| {
                                if let Some(seen) = settings.auto_join_spaces.get_mut(&space_id) {
                                    *seen = next;
                                }
                            });
                        }
                    }
                    // Nothing new, or not in the space (any more).
                    Ok(None) => {}
                    Err(err) => tracing::warn!("auto-join of {space_id} failed: {err:#}"),
                }
                if over == Over::RunAgain {
                    this.run(space_id, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_space_has_one_run_at_a_time() {
        let mut runs = Runs::default();
        let (number, _) = runs.start("!a").unwrap();
        assert!(runs.start("!a").is_none());
        assert!(runs.start("!b").is_some());
        assert_ne!(runs.finish("!a", number), Over::Stopped);
        assert!(runs.start("!a").is_some());
    }

    #[test]
    fn a_change_during_a_run_is_looked_at_after_it() {
        let mut runs = Runs::default();
        let (first, _) = runs.start("!a").unwrap();
        assert!(runs.start("!a").is_none());
        assert!(runs.start("!a").is_none());
        assert_eq!(runs.finish("!a", first), Over::RunAgain);
        let (second, _) = runs.start("!a").unwrap();
        assert_eq!(runs.finish("!a", second), Over::Done);
        // Turned off meanwhile: nothing is left of it.
        let (third, _) = runs.start("!a").unwrap();
        assert!(runs.start("!a").is_none());
        runs.stop("!a");
        assert_eq!(runs.finish("!a", third), Over::Stopped);
        let (fourth, _) = runs.start("!a").unwrap();
        assert_eq!(runs.finish("!a", fourth), Over::Done);
    }

    #[test]
    fn turning_auto_join_off_stops_only_the_run_of_that_space() {
        let mut runs = Runs::default();
        let (number, a) = runs.start("!a").unwrap();
        let (_, b) = runs.start("!b").unwrap();
        runs.stop("!a");
        assert!(a.is_stopped());
        assert!(!b.is_stopped());
        assert_eq!(runs.finish("!a", number), Over::Stopped);
    }

    #[test]
    fn turning_it_on_again_starts_a_run_the_stopped_one_does_not_touch() {
        let mut runs = Runs::default();
        let (old, _) = runs.start("!a").unwrap();
        runs.stop("!a");
        let (new, signal) = runs.start("!a").unwrap();
        assert!(!signal.is_stopped());
        // The stopped run ends late: its result does not count, and the new
        // one is still under way.
        assert_eq!(runs.finish("!a", old), Over::Stopped);
        assert!(runs.start("!a").is_none());
        assert_ne!(runs.finish("!a", new), Over::Stopped);
    }
}
