//! Links to Matrix that another program opens in Diddy: the system starts Diddy with them or hands
//! them to the one that is running. A web page can cause that as well, so nothing in them is
//! trusted.
//!
//! A link leads into an account, and none may be there yet: Diddy is still starting, or nobody is
//! signed in. The latest link waits. One that came while an account was open or opening is for that
//! account only: to follow it is to ask the homeserver about a room or a person, which is nothing
//! for the server of another account or for whoever signs in instead. One that came while nobody
//! was signed in is for whoever signs in next.

use std::ffi::OsString;

use diddy_core::{MatrixLink, SessionState, is_matrix_link, parse_matrix_link};

/// What counts of the arguments of a start. Next to a link nothing else does: whoever wrote the
/// link may have got options in with it, on Windows by a quote. A link that leads nowhere does not
/// count either, and the start only shows the window.
pub fn launch_arguments(mut args: Vec<String>) -> Vec<String> {
    if args.iter().any(|arg| is_matrix_link(arg)) {
        args.retain(|arg| parse_matrix_link(arg).is_some());
        // The last of several is where they would end anyway.
        args.drain(..args.len().saturating_sub(1));
    }
    args
}

/// The arguments to start with again after an update: a link has been followed by then.
pub fn restart_arguments(args: Vec<OsString>) -> Vec<OsString> {
    if args
        .iter()
        .any(|arg| is_matrix_link(&arg.to_string_lossy()))
    {
        return Vec::new();
    }
    args
}

/// The account a link is for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Meant {
    /// Its ID in the list of connections.
    account: String,
    /// Who is signed in; not known before the session is restored.
    user: Option<String>,
}

/// The link that waits to be followed, if any.
#[derive(Clone, Debug, Default)]
pub struct OutsideLink {
    waiting: Option<(MatrixLink, Option<Meant>)>,
}

impl OutsideLink {
    /// A link arrives while `account` is on screen. It replaces the one before.
    pub fn arrived(&mut self, link: MatrixLink, account: &str, session: &SessionState) {
        let user = match session {
            SessionState::LoggedOut => {
                self.waiting = Some((link, None));
                return;
            }
            SessionState::Restoring => None,
            SessionState::LoggedIn { user_id, .. } => Some(user_id.clone()),
        };
        let account = account.to_owned();
        self.waiting = Some((link, Some(Meant { account, user })));
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// The link to follow now that this is on screen, once. `ready`: the rooms are, with nothing
    /// over them. A link that is for another account is dropped.
    pub fn take(
        &mut self,
        account: &str,
        session: &SessionState,
        ready: bool,
    ) -> Option<MatrixLink> {
        let (_, meant) = self.waiting.as_mut()?;
        let user = match session {
            SessionState::LoggedIn { user_id, .. } => Some(user_id),
            _ => None,
        };
        let is_theirs = meant.as_ref().is_none_or(|meant| {
            let unknown = meant.user.is_none() || user.is_none();
            meant.account == account && (unknown || meant.user.as_ref() == user)
        });
        if !is_theirs {
            self.waiting = None;
            return None;
        }
        match session {
            SessionState::Restoring => None,
            SessionState::LoggedOut => {
                if meant.as_ref().is_some_and(|meant| meant.user.is_none()) {
                    // There was no session to restore: nobody was signed in.
                    *meant = None;
                }
                None
            }
            SessionState::LoggedIn { user_id, .. } => {
                *meant = Some(Meant {
                    account: account.to_owned(),
                    user: Some(user_id.clone()),
                });
                let followed = self.waiting.take_if(|_| ready)?;
                Some(followed.0)
            }
        }
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|&arg| arg.to_owned()).collect()
    }

    #[test]
    fn next_to_a_link_no_argument_counts() {
        let link = "matrix:r/lounge:example.org";
        let web = "https://matrix.to/#/@ava:example.org";
        for (given, counts) in [
            (&[link][..], &[link][..]),
            (&[web], &[web]),
            (&[link, web], &[web]),
            (&[link, "--agent-voice", "start"], &[link]),
            (&["--debug-line", link], &[link]),
            // What leads nowhere only shows the window.
            (&["matrix:r/lounge", "--agent-voice"], &[]),
            (&["matrix:", link, "matrix:u/"], &[link]),
            (&["MATRIX:--agent-voice"], &[]),
        ] {
            assert_eq!(launch_arguments(args(given)), counts, "{given:?}");
        }
    }

    #[test]
    fn a_hostile_link_is_no_link() {
        let long = format!("matrix:r/{}:example.org", "a".repeat(100_000));
        for link in [
            long.as_str(),
            "matrix:r/a\nb:example.org",
            "matrix:r/a b:example.org",
            "matrix:r/a%00b:example.org",
            "matrix:r/a%0Ab:example.org",
            "matrix:r/a%E2%80%AEb:example.org",
            "matrix:roomid/%2D%2Dagent-voice",
            "https://matrix.to/#///$event",
        ] {
            assert!(launch_arguments(args(&[link])).is_empty(), "{link:.80}");
        }
    }

    #[test]
    fn a_start_without_a_link_keeps_its_arguments() {
        for given in [
            &[][..],
            &["--agent-voice", "toggle"],
            &["--debug-line=false"],
            &["https://example.org/#/!r:example.org"],
        ] {
            assert_eq!(launch_arguments(args(given)), given);
        }
    }

    #[test]
    fn a_link_is_not_followed_again_after_an_update() {
        let restart = |given: &[&str]| restart_arguments(given.iter().map(Into::into).collect());
        assert!(restart(&["matrix:r/lounge:example.org"]).is_empty());
        assert_eq!(restart(&["--debug-line"]), ["--debug-line"]);
    }

    const LINK: &str = "matrix:r/lounge:example.org";

    fn link(link: &str) -> MatrixLink {
        parse_matrix_link(link).expect("a link")
    }

    fn signed_in(user: &str) -> SessionState {
        SessionState::LoggedIn {
            user_id: user.to_owned(),
            device_id: "DEVICE".to_owned(),
        }
    }

    /// A link that arrives in the account `a` in the state `session`.
    fn waiting(session: &SessionState) -> OutsideLink {
        let mut waiting = OutsideLink::default();
        waiting.arrived(link(LINK), "a", session);
        waiting
    }

    #[test]
    fn a_link_waits_for_the_rooms_and_is_followed_once() {
        let mut waiting = waiting(&SessionState::Restoring);
        assert_eq!(waiting.take("a", &SessionState::Restoring, true), None);
        let ava = signed_in("@ava:example.org");
        assert_eq!(waiting.take("a", &ava, false), None);
        assert!(waiting.is_waiting());
        assert_eq!(waiting.take("a", &ava, true), Some(link(LINK)));
        assert_eq!(waiting.take("a", &ava, true), None);
    }

    #[test]
    fn the_latest_link_counts() {
        let ava = signed_in("@ava:example.org");
        let mut waiting = waiting(&ava);
        waiting.arrived(link("matrix:u/noah:example.org"), "a", &ava);
        let followed = waiting.take("a", &ava, true);
        assert_eq!(followed, Some(link("matrix:u/noah:example.org")));
        assert!(!waiting.is_waiting());
    }

    #[test]
    fn a_link_for_nobody_is_for_whoever_signs_in() {
        for arrives in [SessionState::LoggedOut, SessionState::Restoring] {
            let mut waiting = waiting(&arrives);
            assert_eq!(waiting.take("a", &SessionState::LoggedOut, false), None);
            let noah = signed_in("@noah:example.org");
            assert_eq!(waiting.take("b", &noah, true), Some(link(LINK)));
        }
    }

    #[test]
    fn a_link_for_nobody_is_for_the_first_to_sign_in_only() {
        let mut waiting = waiting(&SessionState::LoggedOut);
        let noah = signed_in("@noah:example.org");
        assert_eq!(waiting.take("a", &noah, false), None);
        assert_eq!(waiting.take("a", &SessionState::LoggedOut, false), None);
        assert_eq!(
            waiting.take("a", &signed_in("@ava:example.org"), true),
            None
        );
        assert!(!waiting.is_waiting());
    }

    #[test]
    fn a_link_for_one_account_is_dropped_in_another() {
        let ava = signed_in("@ava:example.org");
        let noah = signed_in("@noah:example.org");
        for (arrives, account, session) in [
            (&SessionState::Restoring, "b", &SessionState::Restoring),
            (&ava, "b", &noah),
            // Signed out and somebody else in, in the same place of the list.
            (&ava, "a", &noah),
        ] {
            let mut waiting = waiting(arrives);
            assert_eq!(waiting.take(account, session, true), None);
            assert!(!waiting.is_waiting(), "{arrives:?} → {account} {session:?}");
        }
    }

    #[test]
    fn a_link_waits_for_its_account_to_sign_in_again() {
        let ava = signed_in("@ava:example.org");
        let mut waiting = waiting(&ava);
        assert_eq!(waiting.take("a", &SessionState::LoggedOut, false), None);
        assert_eq!(waiting.take("a", &ava, true), Some(link(LINK)));
    }
}
