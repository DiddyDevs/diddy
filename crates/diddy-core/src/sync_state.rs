//! Forwarding of the sync service state to the UI.

use std::time::Duration;

use futures_util::{Stream, StreamExt};
use matrix_sdk_ui::sync_service::State;
use tokio::time::{Instant, sleep_until};

use crate::events::SyncState;

#[cfg(test)]
mod spec;

/// How long the sync has to keep running after it was offline before the UI
/// hears that it runs again.
const RUNNING_HOLD: Duration = Duration::from_secs(2);

/// The UI's view of a sync service state.
pub(crate) fn sync_state(state: State) -> SyncState {
    match state {
        State::Idle | State::Terminated => SyncState::Idle,
        State::Running => SyncState::Running,
        State::Offline => SyncState::Offline,
        State::Error(err) => SyncState::Error(err.to_string()),
    }
}

/// Which states of the sync service the UI hears of, and when.
///
/// After an error the service counts as offline until the server answers
/// `/versions`, and then as running again. An error that lasts while the server
/// answers makes it go back and forth several times a second, and the bar above
/// the app with it.
#[derive(Clone, Debug, Default)]
struct Steady {
    /// The state reported last.
    reported: Option<SyncState>,
    /// A `Running` after `Offline` that has not lasted [`RUNNING_HOLD`] yet.
    holding: bool,
}

/// What to do about a new state.
struct Entered {
    report: Option<SyncState>,
    /// [`RUNNING_HOLD`] starts now; [`Steady::held`] is due at its end.
    start_hold: bool,
}

impl Steady {
    /// The service moved to `state`.
    fn entered(&mut self, state: SyncState) -> Entered {
        let hold = state == SyncState::Running && self.reported == Some(SyncState::Offline);
        let start_hold = hold && !self.holding;
        // Any other state ends the wait: the short `Running` is dropped.
        self.holding = hold;
        let report = if hold { None } else { self.report(state) };
        Entered { report, start_hold }
    }

    /// The held `Running` lasted long enough, or nothing more will come.
    fn held(&mut self) -> Option<SyncState> {
        if !std::mem::take(&mut self.holding) {
            return None;
        }
        self.report(SyncState::Running)
    }

    /// `state`, unless it was the last one reported.
    fn report(&mut self, state: SyncState) -> Option<SyncState> {
        if self.reported.as_ref() == Some(&state) {
            return None;
        }
        self.reported = Some(state.clone());
        Some(state)
    }
}

/// Reports `current` and then the states in `updates` to `emit`: each at once,
/// except that a `Running` after `Offline` is reported only when it has lasted
/// [`RUNNING_HOLD`], and no state twice in a row.
///
/// The sync service's `state()` subscriber only yields *changes* made after it
/// was created. The service moves to `Running` as soon as it is started, which
/// can happen before the task that watches it first runs; without reporting
/// the current value first, that change is lost and the UI stays on
/// "connecting…" for as long as the state does not change again (for an
/// account without rooms, that is forever).
pub(crate) async fn forward(
    current: State,
    mut updates: impl Stream<Item = State> + Unpin,
    emit: impl Fn(SyncState),
) {
    let mut steady = Steady::default();
    let mut due = Instant::now();
    let mut next = Some(current);
    loop {
        if let Some(state) = next.take() {
            let entered = steady.entered(sync_state(state));
            if entered.start_hold {
                due = Instant::now() + RUNNING_HOLD;
            }
            if let Some(state) = entered.report {
                emit(state);
            }
        }
        tokio::select! {
            // A state that has arrived counts before the end of the wait.
            biased;
            update = updates.next() => match update {
                Some(state) => next = Some(state),
                None => break,
            },
            () = async move { sleep_until(due).await }, if steady.holding => {
                if let Some(state) = steady.held() {
                    emit(state);
                }
            }
        }
    }
    if let Some(state) = steady.held() {
        emit(state);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::pin::Pin;

    use futures_util::{FutureExt, stream};

    use super::*;

    fn collect(current: State, updates: Vec<State>) -> Vec<SyncState> {
        let seen = RefCell::new(Vec::new());
        forward(current, stream::iter(updates), |state| {
            seen.borrow_mut().push(state)
        })
        .now_or_never()
        .expect("a finite stream completes at once");
        seen.into_inner()
    }

    #[test]
    fn current_state_is_reported_before_any_update() {
        // The service was already started when the watcher subscribed.
        assert_eq!(collect(State::Running, vec![]), [SyncState::Running]);
    }

    #[test]
    fn updates_follow_the_current_state() {
        assert_eq!(
            collect(State::Idle, vec![State::Running, State::Offline]),
            [SyncState::Idle, SyncState::Running, SyncState::Offline]
        );
    }

    /// The states, each the given milliseconds after the one before it.
    fn timed(updates: Vec<(u64, State)>) -> Pin<Box<dyn Stream<Item = State>>> {
        Box::pin(stream::iter(updates).then(|(after, state)| async move {
            tokio::time::sleep(Duration::from_millis(after)).await;
            state
        }))
    }

    /// What is reported after `current`, with the milliseconds it took.
    async fn reported(current: State, updates: Vec<(u64, State)>) -> Vec<(u128, SyncState)> {
        let start = Instant::now();
        let seen = RefCell::new(Vec::new());
        forward(current, timed(updates), |state| {
            seen.borrow_mut().push((start.elapsed().as_millis(), state))
        })
        .await;
        seen.into_inner()
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_running_is_reported_at_once() {
        assert_eq!(
            reported(State::Idle, vec![(10, State::Running), (5000, State::Idle)]).await,
            [
                (0, SyncState::Idle),
                (10, SyncState::Running),
                (5010, SyncState::Idle)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn going_back_and_forth_shows_as_offline() {
        let mut updates = Vec::new();
        for _ in 0..20 {
            updates.push((250, State::Offline));
            updates.push((10, State::Running));
        }
        updates.push((250, State::Offline));
        assert_eq!(
            reported(State::Running, updates).await,
            [(0, SyncState::Running), (250, SyncState::Offline)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn running_after_offline_is_reported_once_it_has_held() {
        let updates = vec![
            (100, State::Offline),
            (100, State::Running),
            (1000, State::Offline),
            (100, State::Running),
            // Running twice does not start the wait afresh.
            (1500, State::Running),
            (5000, State::Offline),
        ];
        assert_eq!(
            reported(State::Running, updates).await,
            [
                (0, SyncState::Running),
                (100, SyncState::Offline),
                (3300, SyncState::Running),
                (7800, SyncState::Offline)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn another_state_ends_the_wait_at_once() {
        let updates = vec![
            (100, State::Offline),
            (100, State::Running),
            (100, State::Idle),
            (100, State::Running),
        ];
        assert_eq!(
            reported(State::Running, updates).await,
            [
                (0, SyncState::Running),
                (100, SyncState::Offline),
                (300, SyncState::Idle),
                (400, SyncState::Running)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_running_is_reported_when_the_updates_end() {
        let updates = vec![(100, State::Offline), (100, State::Running)];
        assert_eq!(
            reported(State::Running, updates).await,
            [
                (0, SyncState::Running),
                (100, SyncState::Offline),
                (200, SyncState::Running)
            ]
        );
    }

    #[test]
    fn terminated_shows_as_idle() {
        assert_eq!(sync_state(State::Terminated), SyncState::Idle);
    }
}
