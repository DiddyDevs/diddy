//! Joining the rooms of a space, with the answers of the server coming in every
//! order. The steps call [`Queue`]; `join_each` starts what it allows and hands
//! it the answers.
//!
//! The space has a sub-space and four rooms, one more than are joined side by
//! side. Every try may work, fail or be one too many for the server.

use std::collections::BTreeMap;

use diddy_spec::{Model, Rule, check};

use super::*;

const SUB: usize = 0;
const ROOMS: usize = 5;

struct JoinAll;

#[derive(Clone, Debug)]
struct State {
    queue: Queue,
    // What the spec remembers by itself, to judge the queue.
    /// The tries under way, and whether each was to be the only one.
    under_way: BTreeMap<usize, bool>,
    /// The tries that failed, by room not joined.
    failures: [u8; ROOMS],
    limited: bool,
}

#[derive(Clone, Debug)]
enum Action {
    Start,
    End(usize, Tried),
}

/// The room a step has started to join.
fn started(before: &State, after: &State) -> Option<usize> {
    let mut rooms = after.under_way.keys();
    rooms
        .find(|room| !before.under_way.contains_key(*room))
        .copied()
}

/// Whether the first try of the room has ended, and counted.
fn tried(state: &State, room: usize) -> bool {
    state.failures[room] > 0 || state.queue.result(room).is_some()
}

impl Model for JoinAll {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            queue: Queue::new((0..ROOMS).map(|room| room == SUB)),
            under_way: BTreeMap::new(),
            failures: [0; ROOMS],
            limited: false,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.queue.clone().start_next().is_some() {
            actions.push(Action::Start);
        }
        for room in state.under_way.keys() {
            for tried in [Tried::Joined, Tried::Failed, Tried::Limited(Duration::ZERO)] {
                actions.push(Action::End(*room, tried));
            }
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        true
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match action {
            Action::Start => {
                if let Some(turn) = state.queue.start_next() {
                    state.under_way.insert(turn.index, turn.alone);
                }
            }
            Action::End(room, tried) => {
                let alone = state.under_way.remove(room) == Some(true);
                let limited = matches!(tried, Tried::Limited(_));
                state.limited |= limited;
                if *tried == Tried::Failed || (limited && alone) {
                    // Counted no further, so that trying for ever is a circle.
                    state.failures[*room] = (state.failures[*room] + 1).min(3);
                }
                state.queue.ended(*room, *tried);
                if state.queue.result(*room) == Some(true) {
                    state.failures[*room] = 0;
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "at most three joins at once",
                "□ |under way| ≤ 3",
                |_, s: &State| s.under_way.len() <= 3,
            ),
            Rule::step(
                "after a rate limit one at a time",
                "□ (a room is started after a limit ⇒ |under way| = 1)",
                |_, before: &State, _: &Action, after: &State| {
                    !before.limited
                        || started(before, after).is_none()
                        || after.under_way.len() == 1
                },
            ),
            Rule::always(
                "a sub-space is joined by itself",
                "□ (!sub under way ⇒ |under way| = 1)",
                |_, s: &State| !s.under_way.contains_key(&SUB) || s.under_way.len() == 1,
            ),
            Rule::step(
                "a sub-space comes before its rooms",
                "□ (a room is started ⇒ !sub has been tried)",
                |_, before: &State, _: &Action, after: &State| {
                    started(before, after).is_none_or(|room| room == SUB || tried(before, SUB))
                },
            ),
            Rule::step(
                "a second try comes after every first one",
                "□ (a room that failed is started ⇒ every room has been tried)",
                |_, before: &State, _: &Action, after: &State| {
                    started(before, after).is_none_or(|room| {
                        before.failures[room] == 0 || (0..ROOMS).all(|other| tried(before, other))
                    })
                },
            ),
            Rule::always(
                "a room is given up after two failed tries",
                "□ (given up ⇔ failures = 2)",
                |_, s: &State| {
                    (0..ROOMS).all(|room| {
                        (s.queue.result(room) == Some(false)) == (s.failures[room] == 2)
                    })
                },
            ),
            Rule::settled(
                "every room is joined or given up",
                "◇□ ∀ room: joined ∨ given up",
                |_, s: &State| s.queue.is_over(),
            ),
            Rule::possible(
                "rooms are joined side by side",
                "∃◇ |under way| = 3",
                |_, s: &State| s.under_way.len() == 3,
            ),
        ]
    }
}

#[test]
fn the_rooms_of_a_space_are_joined_side_by_side() {
    check(&JoinAll);
}
