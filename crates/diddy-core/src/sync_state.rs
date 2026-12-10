//! Forwarding of the sync service state to the UI.

use futures_util::{Stream, StreamExt};
use matrix_sdk_ui::sync_service::State;

use crate::events::SyncState;

/// The UI's view of a sync service state.
pub(crate) fn sync_state(state: State) -> SyncState {
    match state {
        State::Idle | State::Terminated => SyncState::Idle,
        State::Running => SyncState::Running,
        State::Offline => SyncState::Offline,
        State::Error(err) => SyncState::Error(err.to_string()),
    }
}

/// Reports `current` and then every state in `updates` to `emit`.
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
    emit(sync_state(current));
    while let Some(state) = updates.next().await {
        emit(sync_state(state));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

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

    #[test]
    fn terminated_shows_as_idle() {
        assert_eq!(sync_state(State::Terminated), SyncState::Idle);
    }
}
