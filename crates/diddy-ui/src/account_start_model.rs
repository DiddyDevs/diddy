//! When the accounts of the background start: after the one on screen shows its rooms, and then
//! one after another. Opening an account derives the keys of four databases and syncs, and the
//! user waits for the one on screen (#911).

use std::time::Duration;

use diddy_core::{SessionState, SyncState};

/// How long an account may hold up the next one.
pub const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// Whether nothing is left to wait for in an account that is starting: its rooms show, or they
/// will not any time soon.
pub fn has_started(
    session: &SessionState,
    expired: bool,
    sync: &SyncState,
    has_rooms: bool,
) -> bool {
    match session {
        SessionState::Restoring => false,
        SessionState::LoggedOut => true,
        SessionState::LoggedIn { .. } => {
            has_rooms || expired || matches!(sync, SyncState::Offline | SyncState::Error(_))
        }
    }
}

/// The accounts are told apart by their id in the list, the running ones by the serial number of
/// their core.
#[derive(Clone, Debug)]
pub struct AccountStarts {
    /// The core that is starting, which the next account waits for.
    waits_for: Option<u64>,
    finished: bool,
    /// Accounts that need no start any more: this has started them, or the user has opened them.
    done: Vec<String>,
    /// Those of them the user has opened.
    opened: Vec<String>,
}

impl AccountStarts {
    /// The account on screen starts first, on the core `on_screen`.
    pub fn new(on_screen: u64) -> Self {
        Self {
            waits_for: Some(on_screen),
            finished: false,
            done: Vec::new(),
            opened: Vec::new(),
        }
    }

    /// The core `serial` has started, or [`LONGEST_WAIT`] is over for it. Returns whether the
    /// next account is due, once per core.
    pub fn over(&mut self, serial: u64) -> bool {
        self.waits_for.take_if(|waits| *waits == serial).is_some()
    }

    /// The account to start now, of those `listed`. [`Self::over`] is asked about its core next.
    pub fn next(&mut self, listed: Vec<String>) -> Option<String> {
        let Some(next) = listed.into_iter().find(|id| !self.done.contains(id)) else {
            self.finish();
            return None;
        };
        self.done.push(next.clone());
        Some(next)
    }

    /// Only exhaustion or a failed profile lookup ends discovery. The foreground
    /// session can be ready long before the last background core is created.
    pub fn finish(&mut self) {
        self.finished = true;
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// The user opens the account `id`, which starts it on the screen.
    pub fn opened(&mut self, id: &str) {
        self.done.push(id.to_owned());
        self.opened.push(id.to_owned());
    }

    /// Whether the account `id`, whose start [`Self::next`] asked for, is still to run in the
    /// background. If so, the one after it waits for its core `serial`.
    pub fn started(&mut self, id: &str, serial: u64) -> bool {
        let wanted = !self.opened.iter().any(|opened| opened == id);
        if wanted {
            self.waits_for = Some(serial);
        }
        wanted
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_has_started_once_its_rooms_show_or_will_not() {
        let signed_in = SessionState::LoggedIn {
            user_id: "@ava:example.org".to_owned(),
            device_id: "A".to_owned(),
        };
        let started = |session: &SessionState, sync: SyncState, has_rooms| {
            has_started(session, false, &sync, has_rooms)
        };
        assert!(!started(&SessionState::Restoring, SyncState::Idle, false));
        assert!(started(&SessionState::LoggedOut, SyncState::Idle, false));
        assert!(!started(&signed_in, SyncState::Idle, false));
        assert!(!started(&signed_in, SyncState::Running, false));
        assert!(started(&signed_in, SyncState::Idle, true));
        assert!(started(&signed_in, SyncState::Offline, false));
        assert!(started(&signed_in, SyncState::Error("no".into()), false));
        assert!(has_started(&signed_in, true, &SyncState::Idle, false));
    }

    #[test]
    fn accounts_start_in_the_order_of_the_list() {
        let mut starts = AccountStarts::new(0);
        let list = || vec!["a".to_owned(), "b".to_owned()];
        assert!(starts.over(0));
        assert!(!starts.finished());
        assert_eq!(starts.next(list()).as_deref(), Some("a"));
        assert!(!starts.finished());
        assert_eq!(starts.next(list()).as_deref(), Some("b"));
        assert!(!starts.finished());
        assert_eq!(starts.next(list()), None);
        assert!(starts.finished());
    }

    #[test]
    fn listing_failure_ends_the_wait_for_missing_accounts() {
        let mut starts = AccountStarts::new(0);
        starts.finish();
        assert!(starts.finished());
    }
}
