//! A room that changes while it is opened, read and opened again, in every order: what shows in
//! the end is what the store has.

use diddy_spec::{Model, Rule, check};

use super::*;

const WRITES: u8 = 2;
const OPENS: u8 = 3;

struct Room;

#[derive(Clone, Copy, Debug)]
enum Action {
    /// The sync changes the room in the store.
    Write,
    /// Word of a change reaches the cache.
    Forget,
    /// Word of a change reaches the open room.
    Update,
    Open,
    /// What is being read is there.
    Done,
}

#[derive(Clone, Debug, Default)]
struct State {
    store: u8,
    kept: Kept<u8>,
    /// Changes the cache, and the open room, have yet to hear of.
    forgets: u8,
    updates: u8,
    opens: u8,
    shown: Option<u8>,
    /// What shows was kept: the open room reads again once the cache forgets it.
    from_kept: bool,
    reading: Option<(Ticket, u8)>,
}

impl State {
    fn read(&mut self) {
        self.from_kept = false;
        self.reading = Some((self.kept.ticket(), self.store));
    }
}

impl Model for Room {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.store < WRITES {
            actions.push(Action::Write);
        }
        if state.opens < OPENS {
            actions.push(Action::Open);
        }
        if state.forgets > 0 {
            actions.push(Action::Forget);
        }
        if state.reading.is_some() {
            actions.push(Action::Done);
        } else if state.updates > 0 {
            actions.push(Action::Update);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Forget | Action::Update | Action::Done)
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match action {
            Action::Write => {
                state.store += 1;
                state.forgets += 1;
                // Only a room that is open listens.
                state.updates += u8::from(state.opens > 0);
            }
            Action::Forget => {
                state.forgets -= 1;
                state.kept.forget();
                if state.from_kept {
                    state.read();
                }
            }
            Action::Update => {
                state.updates -= 1;
                state.read();
            }
            Action::Open => {
                state.opens += 1;
                state.updates = 0;
                state.reading = None;
                state.shown = state.kept.get();
                state.from_kept = state.shown.is_some();
                if !state.from_kept {
                    state.read();
                }
            }
            Action::Done => {
                let (ticket, value) = state.reading.take().unwrap();
                state.kept.keep(ticket, value);
                state.shown = Some(value);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the open room shows what the store has",
                "◇□ (open ⇒ shown = store)",
                |_, state| state.opens == 0 || state.shown == Some(state.store),
            ),
            Rule::settled(
                "nothing out of date is kept",
                "◇□ (kept = ∅ ∨ kept = store)",
                |_, state| state.kept.get().is_none_or(|kept| kept == state.store),
            ),
            Rule::possible(
                "a room that did not change is not read again",
                "∃◇ (opens > 1 ∧ from_kept ∧ shown = store)",
                |_, state| state.opens > 1 && state.from_kept && state.shown == Some(state.store),
            ),
        ]
    }
}

#[test]
fn rooms_that_change_while_they_are_read() {
    check(&Room);
}
