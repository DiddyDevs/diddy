//! Links that arrive while accounts are restored, switched, signed out and signed in, in every
//! order.

use diddy_spec::{Model, Rule, check};

use super::*;

const LINKS: u8 = 2;
const MOVES: u8 = 3;
const ACCOUNTS: [&str; 2] = ["a", "b"];
const USERS: [&str; 2] = ["@ava:example.org", "@noah:example.org"];

/// Who a link is for, as the user would say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum For {
    /// The account that is on screen or opening.
    Account(&'static str),
    /// Whoever signs in next: nobody was signed in.
    Next,
}

struct Links;

#[derive(Clone, Debug)]
struct State {
    code: OutsideLink,
    account: usize,
    session: SessionState,
    /// Nothing covers the rooms: an introduction, a dialog.
    uncovered: bool,
    links: u8,
    moves: u8,
    /// The link that arrived last, unless it was followed or somebody else came.
    due: Option<(u8, For)>,
    followed: bool,
    /// A link was followed that was not the one to follow, or in another account.
    astray: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Arrive,
    /// The stored session of the account turns out to be good, or gone.
    Restored(Option<&'static str>),
    SignIn(&'static str),
    SignOut,
    Switch,
    Cover,
    Uncover,
}

fn link(number: u8) -> MatrixLink {
    MatrixLink::User(format!("@{number}:example.org"))
}

fn signed_in(user: &str) -> SessionState {
    SessionState::LoggedIn {
        user_id: user.to_owned(),
        device_id: String::new(),
    }
}

/// The screen has changed: what the window does then, and whether that was right.
fn look(s: &mut State) {
    let user = match &s.session {
        SessionState::LoggedIn { user_id, .. } => USERS.into_iter().find(|user| user == user_id),
        _ => None,
    };
    if let (Some((_, meant)), Some(user)) = (&mut s.due, user) {
        match *meant {
            For::Account(whose) if whose != user => s.due = None,
            _ => *meant = For::Account(user),
        }
    }
    let ready = s.uncovered && user.is_some();
    let taken = s.code.take(ACCOUNTS[s.account], &s.session, ready);
    if let Some(taken) = taken {
        s.astray |= !ready || s.due.is_none_or(|(number, _)| link(number) != taken);
        s.due = None;
        s.followed = true;
    }
}

impl Model for Links {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            code: OutsideLink::default(),
            account: 0,
            session: SessionState::Restoring,
            uncovered: true,
            links: 0,
            moves: 0,
            due: None,
            followed: false,
            astray: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.links < LINKS {
            actions.push(Action::Arrive);
        }
        if s.uncovered {
            if s.moves < MOVES {
                actions.push(Action::Cover);
            }
        } else {
            actions.push(Action::Uncover);
        }
        match s.session {
            SessionState::Restoring => {
                actions.extend([Some(USERS[s.account]), None].map(Action::Restored));
            }
            SessionState::LoggedOut if s.moves < MOVES => {
                actions.extend(USERS.map(Action::SignIn));
            }
            SessionState::LoggedIn { .. } if s.moves < MOVES => actions.push(Action::SignOut),
            _ => {}
        }
        if s.moves < MOVES {
            actions.push(Action::Switch);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Restored(_) | Action::Uncover)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Arrive => {
                s.links += 1;
                let account = ACCOUNTS[s.account];
                s.code.arrived(link(s.links), account, &s.session);
                let meant = match &s.session {
                    SessionState::LoggedOut => For::Next,
                    // Whose session is stored there.
                    SessionState::Restoring => For::Account(USERS[s.account]),
                    SessionState::LoggedIn { user_id, .. } => {
                        For::Account(USERS[usize::from(user_id != USERS[0])])
                    }
                };
                s.due = Some((s.links, meant));
            }
            Action::Restored(user) => {
                s.session = user.map_or(SessionState::LoggedOut, signed_in);
                if let (None, Some((_, meant))) = (user, &mut s.due) {
                    // Nobody was signed in after all.
                    *meant = For::Next;
                }
            }
            Action::SignIn(user) => {
                s.moves += 1;
                s.session = signed_in(user);
            }
            Action::SignOut => {
                s.moves += 1;
                s.session = SessionState::LoggedOut;
            }
            Action::Switch => {
                s.moves += 1;
                s.account = 1 - s.account;
                s.session = SessionState::Restoring;
                // Only a link for nobody comes along.
                s.due = s.due.filter(|&(_, meant)| meant == For::Next);
            }
            Action::Cover => {
                s.moves += 1;
                s.uncovered = false;
            }
            Action::Uncover => s.uncovered = true,
        }
        look(s);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a link is only followed in the account it came for",
                "□ ¬astray",
                |_, s: &State| !s.astray,
            ),
            Rule::settled(
                "the latest link is followed once its account is there",
                "◇□ (signed in ⇒ due = ∅)",
                |_, s: &State| {
                    s.due.is_none() || !matches!(s.session, SessionState::LoggedIn { .. })
                },
            ),
            Rule::possible("a link is followed", "∃◇ followed", |_, s: &State| {
                s.followed
            }),
        ]
    }
}

#[test]
fn a_link_waits_for_its_own_account() {
    check(&Links);
}
