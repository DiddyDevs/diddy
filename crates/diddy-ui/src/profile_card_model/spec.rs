//! "Invite to Room", opened, closed and opened again while the permissions, the
//! rooms in common and the wait for them answer in any order.

use std::collections::HashSet;

use diddy_spec::{Model, Rule, check};

use super::InviteLoad;

struct Dialog;

#[derive(Clone, Debug, Default)]
struct State {
    load: Option<InviteLoad>,
    openings: u64,
    /// The rooms in common are there. They are the card's, not an opening's.
    mutual_known: bool,
    /// Openings whose permissions are under way.
    asking: Vec<u64>,
    /// Openings whose wait for the rooms in common is running.
    waiting: Vec<u64>,
    /// Openings whose permissions have answered.
    answered: Vec<u64>,
    /// The opening of every filling of a list.
    listed: Vec<u64>,
}

#[derive(Clone, Debug)]
enum Action {
    Open,
    Close,
    /// The permissions of an opening, read or not.
    Permissions(u64, bool),
    Waited(u64),
    Mutual,
}

impl Model for Dialog {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.load.is_some() {
            actions.push(Action::Close);
        } else if state.openings < 2 {
            actions.push(Action::Open);
        }
        for &opening in &state.asking {
            actions.push(Action::Permissions(opening, true));
            actions.push(Action::Permissions(opening, false));
        }
        actions.extend(state.waiting.iter().map(|&opening| Action::Waited(opening)));
        if !state.mutual_known {
            actions.push(Action::Mutual);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Permissions(..) | Action::Waited(_) | Action::Mutual
        )
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Open => {
                state.openings += 1;
                state.load = Some(InviteLoad::new(state.openings, state.mutual_known));
                state.asking.push(state.openings);
                state.waiting.push(state.openings);
            }
            Action::Close => state.load = None,
            Action::Permissions(opening, read) => {
                state.asking.retain(|asked| *asked != opening);
                state.answered.push(opening);
                let allowed = read.then(|| HashSet::from([format!("!{opening}")]));
                let listed = state
                    .load
                    .as_mut()
                    .and_then(|load| load.permissions(opening, allowed).map(|_| load.opening()));
                state.listed.extend(listed);
            }
            Action::Waited(opening) => {
                state.waiting.retain(|waited| *waited != opening);
                let listed = state
                    .load
                    .as_mut()
                    .and_then(|load| load.waited(opening).map(|_| load.opening()));
                state.listed.extend(listed);
            }
            Action::Mutual => {
                state.mutual_known = true;
                let listed = state
                    .load
                    .as_mut()
                    .and_then(|load| load.mutual_known().map(|_| load.opening()));
                state.listed.extend(listed);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::<Self>::always(
                "the list is filled once",
                "□ ∀ o: |listed(o)| ≤ 1",
                |_, state: &State| {
                    (1..=state.openings)
                        .all(|opening| state.listed.iter().filter(|o| **o == opening).count() <= 1)
                },
            ),
            Rule::<Self>::always(
                "the list is filled after the permissions answered",
                "□ (o ∈ listed ⇒ o ∈ answered)",
                |_, state: &State| state.listed.iter().all(|o| state.answered.contains(o)),
            ),
            Rule::<Self>::step(
                "the list waits for the rooms in common",
                "□ (lists(o) ⇒ mutual′ ∨ o ∉ waiting′)",
                |_, before: &State, _: &Action, after: &State| {
                    after.listed.len() == before.listed.len()
                        || after.mutual_known
                        || after
                            .listed
                            .last()
                            .is_some_and(|o| !after.waiting.contains(o))
                },
            ),
            Rule::<Self>::step(
                "an answer for another opening changes nothing",
                "□ (answer(o) ∧ o ≠ open ⇒ load′ = load ∧ listed′ = listed)",
                |_, before: &State, action: &Action, after: &State| match action {
                    Action::Permissions(opening, _) | Action::Waited(opening) => {
                        before
                            .load
                            .as_ref()
                            .is_some_and(|load| load.opening() == *opening)
                            || (before.load == after.load && before.listed == after.listed)
                    }
                    _ => true,
                },
            ),
            Rule::<Self>::settled(
                "the open dialog lists its rooms",
                "◇□ (open = o ⇒ o ∈ listed)",
                |_, state: &State| {
                    state
                        .load
                        .as_ref()
                        .is_none_or(|load| state.listed.contains(&load.opening()))
                },
            ),
            Rule::<Self>::possible(
                "rooms are listed without the rooms in common",
                "∃◇ (listed ≠ ∅ ∧ ¬mutual)",
                |_, state: &State| !state.listed.is_empty() && !state.mutual_known,
            ),
        ]
    }
}

#[test]
fn the_invite_dialog_lists_its_rooms_once() {
    check(&Dialog);
}
