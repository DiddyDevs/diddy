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
    last: u64,
}

impl Runs {
    /// Starts a run for `space_id`, unless one is under way: its number, and
    /// the signal that stops it.
    fn start(&mut self, space_id: &str) -> Option<(u64, StopSignal)> {
        if self.by_space.contains_key(space_id) {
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
    }

    /// Run `number` of `space_id` is over. Whether its result counts: not if
    /// it was stopped, even when auto-join is on again by now.
    fn finish(&mut self, space_id: &str, number: u64) -> bool {
        let current = self
            .by_space
            .get(space_id)
            .is_some_and(|(running, _)| *running == number);
        if current {
            self.by_space.remove(space_id);
        }
        current
    }
}

pub struct SpaceAutoJoin {
    state: Entity<AppState>,
    runs: Runs,
    /// Spaces waiting for [`SETTLE`] to pass before a run.
    settling: HashSet<String>,
    /// Spaces that had auto-join on at the last settings change.
    enabled: Vec<String>,
}

impl SpaceAutoJoin {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
            if let CoreEvent::SpaceChildChanged { space_id } = event {
                this.settle(space_id.clone(), cx);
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
            settling: HashSet::new(),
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

    fn settle(&mut self, space_id: String, cx: &mut Context<Self>) {
        if !prefs::get(cx).auto_joins(&space_id) || !self.settling.insert(space_id.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |this, cx| {
                this.settling.remove(&space_id);
                this.run(space_id, cx);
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
                if !this.runs.finish(&space_id, number) {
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
                    // Not in the space, or signed out.
                    Ok(None) => {}
                    Err(err) => tracing::warn!("auto-join of {space_id} failed: {err:#}"),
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
        assert!(runs.finish("!a", number));
        assert!(runs.start("!a").is_some());
    }

    #[test]
    fn turning_auto_join_off_stops_only_the_run_of_that_space() {
        let mut runs = Runs::default();
        let (number, a) = runs.start("!a").unwrap();
        let (_, b) = runs.start("!b").unwrap();
        runs.stop("!a");
        assert!(a.is_stopped());
        assert!(!b.is_stopped());
        assert!(!runs.finish("!a", number));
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
        assert!(!runs.finish("!a", old));
        assert!(runs.start("!a").is_none());
        assert!(runs.finish("!a", new));
    }
}
