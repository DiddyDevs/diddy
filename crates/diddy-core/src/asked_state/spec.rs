//! What is known of the state the app asks for is right in the end, in every order in which people
//! change that state, sync brings that or leaves it out, the server answers or does not, and people
//! open the room, leave it or change the account.

use std::collections::VecDeque;
use std::sync::LazyLock;

use diddy_spec::{Model, Rule, check};

use super::*;

const KIND: &str = "org.example.state";
const KEYS: [&str; 2] = ["a", "b"];
/// How often each of these happens.
const EVENTS: u8 = 2;
const USES: u8 = 2;
const FAILURES: u8 = 1;
/// A gap, a departure, a change of account, or that the state is asked for whatever is known.
const BREAKS: u8 = 1;

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// An event says something as long as it was not redacted.
impl Content for u8 {
    const TYPES: &'static [&'static str] = &[KIND];

    fn read(_: &Key, _: &str, content: Value) -> Option<Self> {
        content.as_u64()?.try_into().ok()
    }
}

/// For each key the number of its event.
type Events = [Option<u8>; 2];

struct Room;

/// An update that sync has under way.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Update {
    Set(usize, u8),
    Redacted(u8),
    /// Something was left out here.
    Gap,
}

#[derive(Clone, Debug)]
struct Request {
    ticket: u64,
    /// What the server said, once it has.
    answer: Option<Events>,
    /// The keys sync brought news of since.
    overtaken: [bool; 2],
    /// Something was missed since, this is no longer the room or the account that asked, or the
    /// server was asked again.
    void: bool,
}

#[derive(Clone, Debug)]
struct State {
    server: Events,
    updates: VecDeque<Update>,
    record: Option<Record<u8>>,
    requests: Vec<Request>,
    tickets: u64,
    /// Somebody looks at the room, and the user is in it.
    open: bool,
    joined: bool,
    /// The last request that counts was answered, or was not.
    answered: bool,
    failed: bool,
    now: Instant,
    events: u8,
    uses: u8,
    failures: u8,
    breaks: u8,
}

#[derive(Clone, Debug)]
enum Action {
    /// Somebody sends the event of a key, anew if there is one.
    Send(usize),
    Redact(usize),
    /// Opens what shows the state, or presses a key in it.
    Use,
    /// Asks for the state as it is now, whatever is known.
    Reload,
    Close,
    /// Another account, or the caches are emptied.
    Forget,
    Leave,
    Join,
    /// Sync leaves out the next update.
    Skip,
    Sync,
    /// The server reads the room's state for the request.
    Answer(usize),
    Arrive(usize),
    Fail(usize),
    /// [`RETRY_AFTER`] passes, and sync brings something from elsewhere.
    Wait,
}

fn new() -> Record<u8> {
    Record::from(Known::default())
}

fn news(key: usize, event: u8) -> News<u8> {
    News::Set {
        key: (KIND.to_owned(), KEYS[key].to_owned()),
        event_id: Some(event.to_string()),
        content: Some(event),
    }
}

impl State {
    fn shown(&self) -> Events {
        KEYS.map(|key| {
            let mut known = self.record.as_ref()?.known().iter();
            known.find_map(|((_, known), event)| (known == key).then_some(*event))
        })
    }

    /// As the caches of `service/asked_state.rs` do it.
    fn ask(&mut self) {
        let Some(record) = self.record.as_mut().filter(|_| self.joined) else {
            return;
        };
        if record.ask(self.tickets, self.now) {
            self.request();
        }
    }

    fn request(&mut self) {
        self.requests.push(Request {
            ticket: self.tickets,
            answer: None,
            overtaken: [false; 2],
            void: false,
        });
        self.tickets += 1;
    }

    /// As it does after every update for the rooms somebody looks at.
    fn ask_if_open(&mut self) {
        if self.open {
            self.ask();
        }
    }

    fn void(&mut self) {
        self.requests
            .iter_mut()
            .for_each(|request| request.void = true);
        (self.answered, self.failed) = (false, false);
    }

    fn miss(&mut self) {
        self.record.iter_mut().for_each(Record::miss);
        self.void();
    }

    fn send(&mut self, update: Update) {
        if self.joined {
            self.updates.push_back(update);
        }
    }
}

impl Model for Room {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            server: [Some(0), None],
            updates: VecDeque::new(),
            record: None,
            requests: Vec::new(),
            tickets: 0,
            open: false,
            joined: true,
            answered: false,
            failed: false,
            now: *START,
            events: 0,
            uses: 0,
            failures: 0,
            breaks: 0,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.events < EVENTS {
            actions.extend([Action::Send(0), Action::Send(1)]);
            actions.extend((0..2).filter_map(|k| state.server[k].map(|_| Action::Redact(k))));
        }
        if state.uses < USES {
            actions.push(Action::Use);
        }
        if state.open {
            actions.push(Action::Close);
        }
        if state.breaks < BREAKS {
            if state.joined {
                actions.extend([Action::Leave, Action::Reload]);
            }
            if state.record.is_some() {
                actions.push(Action::Forget);
            }
            if state
                .updates
                .front()
                .is_some_and(|next| *next != Update::Gap)
            {
                actions.push(Action::Skip);
            }
        }
        if !state.joined {
            actions.push(Action::Join);
        }
        if !state.updates.is_empty() {
            actions.push(Action::Sync);
        }
        for (i, request) in state.requests.iter().enumerate() {
            actions.push(match request.answer {
                None => Action::Answer(i),
                Some(_) => Action::Arrive(i),
            });
            if state.failures < FAILURES {
                actions.push(Action::Fail(i));
            }
        }
        if state.failed {
            actions.push(Action::Wait);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Sync | Action::Answer(_) | Action::Arrive(_) | Action::Wait
        )
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Send(key) => {
                state.events += 1;
                state.server[key] = Some(state.events);
                state.send(Update::Set(key, state.events));
            }
            Action::Redact(key) => {
                state.events += 1;
                if let Some(event) = state.server[key].take() {
                    state.send(Update::Redacted(event));
                }
            }
            Action::Use => {
                state.uses += 1;
                state.open = true;
                state.record.get_or_insert_with(new);
                state.ask();
            }
            Action::Reload => {
                state.breaks += 1;
                let record = state.record.get_or_insert_with(new);
                record.ask_again(state.tickets);
                (state.requests.iter_mut()).for_each(|request| request.void = true);
                state.request();
            }
            Action::Close => state.open = false,
            Action::Forget => {
                state.breaks += 1;
                state.open = false;
                state.record = None;
                state.void();
            }
            Action::Leave => {
                state.breaks += 1;
                state.joined = false;
                state.updates.clear();
                state.miss();
            }
            Action::Join => {
                state.joined = true;
                state.updates.push_back(Update::Gap);
            }
            Action::Skip => {
                state.breaks += 1;
                state.updates[0] = Update::Gap;
            }
            Action::Sync => {
                let update = state.updates.pop_front().expect("an update");
                // What came before the room was opened is in the answer.
                match (update, &mut state.record) {
                    (Update::Gap, _) => state.miss(),
                    (Update::Set(key, event), Some(record)) => {
                        record.hear(news(key, event));
                        (state.requests.iter_mut()).for_each(|r| r.overtaken[key] = true);
                    }
                    (Update::Redacted(event), Some(record)) => {
                        record.hear(News::Redacted(event.to_string()));
                    }
                    (_, None) => {}
                }
                state.ask_if_open();
            }
            Action::Answer(i) => state.requests[i].answer = Some(state.server),
            Action::Arrive(i) => {
                let request = state.requests.remove(i);
                let events = (request.answer.iter().flatten().enumerate())
                    .filter_map(|(key, event)| Some(news(key, (*event)?)))
                    .collect();
                if let Some(record) = &mut state.record {
                    record.answer(request.ticket, Some(events), state.now);
                }
                if !request.void {
                    (state.answered, state.failed) = (true, false);
                }
            }
            Action::Fail(i) => {
                state.failures += 1;
                let request = state.requests.remove(i);
                if let Some(record) = &mut state.record {
                    record.answer(request.ticket, None, state.now);
                }
                state.failed |= !request.void;
            }
            Action::Wait => {
                state.failed = false;
                state.now += RETRY_AFTER;
                state.ask_if_open();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "whoever looks at a room sees its state",
                "◇□ (open ∧ joined ⇒ shown = server)",
                |_, s: &State| !s.open || !s.joined || s.shown() == s.server,
            ),
            Rule::step(
                "a late answer takes nothing back that sync brought",
                "□ (arrive(r) ∧ k ∈ r.overtaken ⇒ shown′[k] = shown[k])",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::Arrive(i) => (0..2).all(|key| {
                        !before.requests[i].overtaken[key]
                            || after.shown()[key] == before.shown()[key]
                    }),
                    _ => true,
                },
            ),
            Rule::step(
                "an answer from before a gap, a departure, another account or another request is dropped",
                "□ (arrive(r) ∧ r.void ⇒ shown′ = shown)",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::Arrive(i) => {
                        !before.requests[i].void || after.shown() == before.shown()
                    }
                    _ => true,
                },
            ),
            Rule::step(
                "no answer hides nothing",
                "□ (fail(r) ⇒ shown′ = shown)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Fail(_)) || after.shown() == before.shown()
                },
            ),
            Rule::always(
                "one request at a time",
                "□ |{r ∈ requests : ¬r.void}| ≤ 1",
                |_, s: &State| s.requests.iter().filter(|request| !request.void).count() <= 1,
            ),
            Rule::step(
                "the server is asked once, and not at every key after it failed",
                "□ (use ∧ (answered ∨ failed) ⇒ requests′ = requests)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Use)
                        || !(before.answered || before.failed)
                        || after.requests.len() == before.requests.len()
                },
            ),
            Rule::possible(
                "a change passes an answer",
                "∃◇ (shown[0] ≠ r.answer[0] ∧ r.overtaken[0] ∧ ¬r.void)",
                |_, s: &State| {
                    s.requests.iter().any(|request| {
                        let answer = request.answer.map(|answer| answer[0]);
                        !request.void
                            && request.overtaken[0]
                            && answer.is_some_and(|event| event != s.shown()[0])
                    })
                },
            ),
        ]
    }
}

#[test]
fn the_state_of_a_room_is_right_in_the_end() {
    check(&Room);
}
