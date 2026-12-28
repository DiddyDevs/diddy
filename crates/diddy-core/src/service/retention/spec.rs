//! What is known of a room's limit is right in the end, in every order in which people change it,
//! the open room and lists ask for it, and the answers arrive or do not.

use std::sync::LazyLock;

use diddy_spec::{Model, Rule, check};
use matrix_sdk::ruma::room_id;

use super::*;

static NOW: LazyLock<Instant> = LazyLock::new(Instant::now);

fn room() -> &'static RoomId {
    room_id!("!a:example.org")
}

/// A room that is on screen, and lists that hold messages of it. How often each of these happens.
struct OpenRoom {
    changes: u64,
    lists: u8,
    failures: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Purpose {
    List,
    /// The open room asks after it opened, after a change and after a failure.
    Watch,
    /// The user sets this limit.
    Save(u64),
}

#[derive(Clone, Debug)]
struct Sent {
    ticket: u64,
    purpose: Purpose,
    /// The limit the server had, or has taken over, once it has read the request.
    answer: Option<u64>,
}

#[derive(Clone, Debug)]
struct State {
    /// The limit, a new number with every change.
    server: u64,
    rooms: Rooms<()>,
    sent: Vec<Sent>,
    /// The newest request that reads.
    newest: u64,
    /// The open room has yet to ask.
    due: u8,
    changes: u64,
    lists: u8,
    failures: u8,
}

#[derive(Clone, Debug)]
enum Action {
    /// Somebody else sets another limit.
    Change,
    Save,
    LoadList,
    /// Sync brings a change, or it is time to try again.
    Watch,
    /// The server reads the request.
    Answer(usize),
    Arrive(usize),
    Fail(usize),
}

impl State {
    fn known(&self) -> Option<u64> {
        self.rooms.fresh(room(), Duration::MAX, *NOW)?.as_u64()
    }

    /// As [`RetentionCache::refresh`] does it.
    fn ask(&mut self, purpose: Purpose, max_age: Duration) {
        if self.rooms.fresh(room(), max_age, *NOW).is_some()
            || self.rooms.join(room(), max_age, *NOW).is_some()
        {
            return;
        }
        let ticket = self.rooms.ask(room(), (), *NOW);
        self.newest = ticket;
        self.send(ticket, purpose);
    }

    fn send(&mut self, ticket: u64, purpose: Purpose) {
        self.sent.push(Sent {
            ticket,
            purpose,
            answer: None,
        });
    }
}

impl Model for OpenRoom {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            server: 0,
            rooms: Rooms::default(),
            sent: Vec::new(),
            newest: 0,
            due: 1,
            changes: 0,
            lists: 0,
            failures: 0,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.changes < self.changes {
            actions.extend([Action::Change, Action::Save]);
        }
        if state.lists < self.lists {
            actions.push(Action::LoadList);
        }
        if state.due > 0 {
            actions.push(Action::Watch);
        }
        for (i, sent) in state.sent.iter().enumerate() {
            actions.push(match sent.answer {
                None => Action::Answer(i),
                Some(_) => Action::Arrive(i),
            });
            if state.failures < self.failures {
                actions.push(Action::Fail(i));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Watch | Action::Answer(_) | Action::Arrive(_)
        )
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Change => {
                state.changes += 1;
                state.server = state.changes;
                state.due += 1;
            }
            Action::Save => {
                state.changes += 1;
                let ticket = state.rooms.next_ticket();
                state.send(ticket, Purpose::Save(state.changes));
            }
            Action::LoadList => {
                state.lists += 1;
                state.ask(Purpose::List, MAX_AGE);
            }
            Action::Watch => {
                state.due -= 1;
                state.ask(Purpose::Watch, Duration::ZERO);
            }
            Action::Answer(i) => {
                if let Purpose::Save(limit) = state.sent[i].purpose {
                    state.server = limit;
                    state.due += 1;
                }
                state.sent[i].answer = Some(state.server);
            }
            Action::Arrive(i) => {
                let sent = state.sent.remove(i);
                let limit = Value::from(sent.answer.expect("an answer"));
                state.rooms.answer(room(), sent.ticket, limit, *NOW);
                state.rooms.close(room(), sent.ticket);
            }
            Action::Fail(i) => {
                state.failures += 1;
                let sent = state.sent.remove(i);
                state.rooms.close(room(), sent.ticket);
                if sent.purpose == Purpose::Watch {
                    state.due += 1;
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "an open room knows in the end what the server says",
                "◇□ known = server",
                |_, s: &State| s.known() == Some(s.server),
            ),
            Rule::step(
                "the answer to an earlier request takes nothing back",
                "□ (arrive(r) ∧ r.ticket < known.ticket ⇒ known′ = known)",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::Arrive(i) => {
                        let known = before.rooms.answers.get(room());
                        known.is_none_or(|known| before.sent[i].ticket > known.ticket)
                            || after.known() == before.known()
                    }
                    _ => true,
                },
            ),
            Rule::step(
                "who asks while the newest request is on its way joins it",
                "□ (list ∧ newest ∈ sent ⇒ sent′ = sent)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::LoadList)
                        || before.sent.iter().all(|sent| sent.ticket != before.newest)
                        || after.sent.len() == before.sent.len()
                },
            ),
            Rule::possible(
                "a later request is answered first",
                "∃◇ (r.answer ≠ known ∧ r.ticket < known.ticket)",
                |_, s: &State| {
                    let known = s.rooms.answers.get(room());
                    s.sent.iter().any(|sent| {
                        sent.answer.is_some()
                            && sent.answer != s.known()
                            && known.is_some_and(|known| sent.ticket < known.ticket)
                    })
                },
            ),
        ]
    }
}

#[test]
fn the_limit_of_a_room_is_right_in_the_end() {
    // Both at once would be too many orders to go through.
    check(&OpenRoom {
        changes: 1,
        lists: 2,
        failures: 1,
    });
    check(&OpenRoom {
        changes: 2,
        lists: 1,
        failures: 0,
    });
}
