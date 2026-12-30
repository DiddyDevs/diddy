//! A notification clicked before the app can open what it is about: the tap
//! may have started the app, and its accounts are still being restored. The tap waits for its
//! account. Once that is there, a room that is not listed yet is waited for by
//! [`crate::waiting_room_model`].

use diddy_core::SessionState;

/// A missing or unreadable session ends the initial restore. A click for
/// another account can still be waiting for its own session at that point.
pub fn cancel_on_reset(previous: &SessionState) -> bool {
    *previous != SessionState::Restoring
}

/// How the account of a tapped notification is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Account {
    /// On screen and signed in.
    OnScreen,
    /// Running behind the one on screen.
    Behind,
    /// Being restored, or not started yet.
    Coming,
    /// Signed out, or its session is over.
    Gone,
}

/// What becomes of a tap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Open it in the account on screen.
    Open,
    /// Open it in its account, which comes to the front for it.
    Switch,
    Wait,
    Forget,
}

impl Account {
    /// An invitation click can precede the first list. Once it arrives, an
    /// empty list means the invitation was handled elsewhere.
    pub fn background_invites(present: Option<bool>) -> Self {
        match present {
            None => Self::Coming,
            Some(false) => Self::Gone,
            Some(true) => Self::Behind,
        }
    }

    fn next(self) -> Next {
        match self {
            Self::OnScreen => Next::Open,
            Self::Behind => Next::Switch,
            Account::Coming => Next::Wait,
            Self::Gone => Next::Forget,
        }
    }
}

/// The tap that waits, if any: the newest one, as nobody wants to be taken to two places.
#[derive(Clone, Debug, Default)]
pub struct Tapped(Option<String>);

impl Tapped {
    /// A notification was tapped.
    pub fn tap(&mut self, tag: &str) {
        self.0 = Some(tag.to_owned());
    }

    /// The user went somewhere else in the meantime.
    pub fn left(&mut self) {
        self.0 = None;
    }

    pub fn waits(&self) -> bool {
        self.0.is_some()
    }

    /// What to do now that something changed, with the tag of the notification. Each tap is
    /// handed out once.
    pub fn take(&mut self, account: impl Fn(&str) -> Account) -> Option<(String, Next)> {
        let next = account(self.0.as_deref()?).next();
        if next == Next::Wait {
            return None;
        }
        Some((self.0.take()?, next))
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_foreground_restore_keeps_the_other_accounts_invitation() {
        let mut tap = Tapped::default();
        tap.tap("other/invites");
        assert!(!cancel_on_reset(&SessionState::Restoring));
        assert_eq!(tap.take(|_| Account::background_invites(None)), None);
        assert_eq!(
            tap.take(|_| Account::background_invites(Some(true))),
            Some(("other/invites".into(), Next::Switch))
        );
        assert!(!tap.waits());
        assert!(cancel_on_reset(&SessionState::LoggedIn {
            user_id: "@alice:example.org".into(),
            device_id: "A".into(),
        }));
    }

    #[test]
    fn a_resolved_empty_invite_list_does_not_open_for_a_later_invite() {
        let mut tap = Tapped::default();
        tap.tap("other/invites");
        assert_eq!(
            tap.take(|_| Account::background_invites(Some(false))),
            Some(("other/invites".into(), Next::Forget))
        );
        assert_eq!(tap.take(|_| Account::background_invites(Some(true))), None);
    }

    #[test]
    fn a_tap_that_starts_the_app_waits_for_the_session() {
        let mut tapped = Tapped::default();
        tapped.tap("main/!room");
        assert_eq!(tapped.take(|_| Account::Coming), None);
        assert!(tapped.waits());
        let opened = tapped.take(|_| Account::OnScreen);
        assert_eq!(opened, Some(("main/!room".into(), Next::Open)));
        assert_eq!(tapped.take(|_| Account::OnScreen), None);
    }

    #[test]
    fn a_tap_for_an_account_that_is_gone_is_forgotten() {
        let mut tapped = Tapped::default();
        tapped.tap("other/!room");
        let (_, next) = tapped.take(|_| Account::Gone).unwrap();
        assert_eq!(next, Next::Forget);
        assert!(!tapped.waits());
    }

    #[test]
    fn the_last_tap_counts() {
        let mut tapped = Tapped::default();
        tapped.tap("main/!a");
        tapped.tap("other/!b");
        let opened = tapped.take(|tag| {
            assert_eq!(tag, "other/!b");
            Account::Behind
        });
        assert_eq!(opened, Some(("other/!b".into(), Next::Switch)));
    }
}
