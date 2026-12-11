//! "Auto-Join Rooms" of a space's menu, running in the background as the
//! previous client's `useSpaceAutoJoinWorker` does: for every space that has
//! it on, joins the rooms that are new to the space. It runs when it is
//! turned on, shortly after a room is added to such a space, a few seconds
//! after start and every ten minutes as a safety net.

use std::collections::HashSet;
use std::time::Duration;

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

pub struct SpaceAutoJoin {
    state: Entity<AppState>,
    /// Spaces with a run under way.
    running: HashSet<String>,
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
            running: HashSet::new(),
            settling: HashSet::new(),
            enabled: prefs::current(cx).auto_join_spaces.into_keys().collect(),
        }
    }

    fn run_all(&mut self, cx: &mut Context<Self>) {
        for space_id in prefs::current(cx).auto_join_spaces.into_keys() {
            self.run(space_id, cx);
        }
    }

    fn settle(&mut self, space_id: String, cx: &mut Context<Self>) {
        if !prefs::current(cx).auto_joins(&space_id) || !self.settling.insert(space_id.clone()) {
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
        let Some(seen) = prefs::current(cx).auto_join_spaces.get(&space_id).cloned() else {
            return;
        };
        let signed_in = matches!(self.state.read(cx).session, SessionState::LoggedIn { .. });
        if !signed_in || !self.running.insert(space_id.clone()) {
            return;
        }
        let request = self
            .state
            .read(cx)
            .core()
            .auto_join_space(space_id.clone(), seen);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.running.remove(&space_id);
                match result {
                    Ok(Some(next)) => {
                        // Only on change: every write saves and redraws.
                        let unchanged = prefs::current(cx)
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
