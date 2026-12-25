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
    /// What the user expects to be taken to.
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
    /// The account was restored, or its session turned out to be over.
    Restore {
        account: usize,
        ok: bool,
    },
    SignOut(usize),
}

const TAGS: [&str; 2] = ["0/!room", "1/!room"];

/// What the client does whenever something changed.
fn look(s: &mut State, late: bool) {
    let accounts = s.accounts;
    let of = |tag: &str| TAGS.iter().position(|other| *other == tag).expect("known");
    let Some((tag, next)) = s.tapped.take(|tag| accounts[of(tag)]) else {
        return;
    };
    let account = of(&tag);
    let there = matches!(accounts[account], Account::OnScreen | Account::Behind);
    match next {
        Next::Open | Next::Switch => {
            s.astray |= s.expected != Some(account)
                || !there
                || (next == Next::Open) != (accounts[account] == Account::OnScreen);
            s.opened_late |= late;
        }
        Next::Forget => s.astray |= there,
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
            actions.extend([0, 1].map(Action::Tap));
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
        matches!(action, Action::Restore { .. })
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Tap(account) => {
                s.taps += 1;
                s.expected = Some(account);
                s.tapped.tap(TAGS[account]);
                look(s, false);
            }
            Action::Move => {
                s.moves += 1;
                s.expected = None;
                s.tapped.left();
            }
            Action::Restore { account, ok } => {
                s.accounts[account] = match (ok, account) {
                    (false, _) => Account::Gone,
                    (true, 0) => Account::OnScreen,
                    (true, _) => Account::Behind,
                };
                look(s, true);
            }
            Action::SignOut(account) => {
                s.accounts[account] = Account::Gone;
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
