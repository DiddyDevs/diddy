//! Taps on notifications of two accounts, in every order in which they are restored, sign out and
//! the user goes somewhere else.

use diddy_spec::{Model, Rule, check};

use super::*;

const TAPS: u8 = 2;
const MOVES: u8 = 1;

struct Phone;

#[derive(Clone, Debug)]
struct State {
    tapped: Tapped,
    /// The account on screen and the other one.
    accounts: [Account; 2],
    invites: Option<bool>,
    /// Index of the notification the user expects to open.
    expected: Option<usize>,
    taps: u8,
    moves: u8,
    astray: bool,
    opened_late: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Tap(usize),
    Move,
    Invites(bool),
    /// The account was restored, or its session turned out to be over.
    Restore {
        account: usize,
        ok: bool,
    },
    SignOut(usize),
}

const INVITES: usize = 2;
const TAGS: [&str; 3] = ["0/!room", "1/!room", "1/invites"];
const ACCOUNT_OF: [usize; 3] = [0, 1, 1];

/// What the client does whenever something changed.
fn look(s: &mut State, late: bool) {
    let accounts = s.accounts;
    let of = |tag: &str| TAGS.iter().position(|other| *other == tag).expect("known");
    let invites = s.invites;
    let Some((tag, next)) = s.tapped.take(|tag| match of(tag) {
        INVITES if accounts[1] == Account::Behind => Account::background_invites(invites),
        index => accounts[ACCOUNT_OF[index]],
    }) else {
        return;
    };
    let index = of(&tag);
    let account = ACCOUNT_OF[index];
    let there = matches!(accounts[account], Account::OnScreen | Account::Behind)
        && (index != INVITES || invites == Some(true));
    match next {
        Next::Open | Next::Switch => {
            s.astray |= s.expected != Some(index)
                || !there
                || (next == Next::Open) != (accounts[account] == Account::OnScreen);
            s.opened_late |= late;
        }
        Next::Forget => {
            s.astray |=
                there || (index == INVITES && accounts[1] == Account::Behind && invites.is_none());
        }
        Next::Wait => unreachable!("not handed out"),
    }
    s.expected = None;
}

impl Model for Phone {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            tapped: Tapped::default(),
            accounts: [Account::Coming; 2],
            invites: None,
            expected: None,
            taps: 0,
            moves: 0,
            astray: false,
            opened_late: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.taps < TAPS {
            actions.extend((0..TAGS.len()).map(Action::Tap));
        }
        if s.accounts[1] == Account::Behind && s.invites.is_none() {
            actions.extend([true, false].map(Action::Invites));
        }
        if s.moves < MOVES {
            actions.push(Action::Move);
        }
        for (account, state) in s.accounts.iter().enumerate() {
            match state {
                Account::Coming => {
                    actions.extend([true, false].map(|ok| Action::Restore { account, ok }));
                }
                Account::Gone => {}
                _ => actions.push(Action::SignOut(account)),
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Restore { .. } | Action::Invites(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Tap(index) => {
                s.taps += 1;
                s.expected = Some(index);
                s.tapped.tap(TAGS[index]);
                look(s, false);
            }
            Action::Move => {
                s.moves += 1;
                s.expected = None;
                s.tapped.left();
            }
            Action::Invites(present) => {
                s.invites = Some(present);
                look(s, true);
            }
            Action::Restore { account, ok } => {
                if account == 0 && !ok && cancel_on_reset(&SessionState::Restoring) {
                    s.tapped.left();
                }
                s.accounts[account] = match (ok, account) {
                    (false, _) => Account::Gone,
                    (true, 0) => Account::OnScreen,
                    (true, _) => Account::Behind,
                };
                look(s, true);
            }
            Action::SignOut(account) => {
                s.accounts[account] = Account::Gone;
                if account == 0 {
                    s.expected = None;
                    if cancel_on_reset(&SessionState::LoggedIn {
                        user_id: "@alice:example.org".into(),
                        device_id: "A".into(),
                    }) {
                        s.tapped.left();
                    }
                }
                look(s, true);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a tap only opens what the user still expects, in its account",
                "□ ¬astray",
                |_, s: &State| !s.astray,
            ),
            Rule::settled(
                "every tap comes to an end",
                "◇□ (expected = ∅ ∧ ¬waits)",
                |_, s: &State| s.expected.is_none() && !s.tapped.waits(),
            ),
            Rule::possible(
                "a tap that started the app opens its room later",
                "∃◇ opened_late",
                |_, s: &State| s.opened_late,
            ),
        ]
    }
}

#[test]
fn a_tap_opens_its_room_once_its_account_is_there() {
    check(&Phone);
}
