//! What is known of a room's bots is right in the end, in every order in which bots announce
//! themselves, sync brings that or leaves it out, the server answers or does not, and people open
//! the room, leave it or change the account.

use std::collections::VecDeque;
use std::sync::LazyLock;

use diddy_spec::{Model, Rule, check};

use super::*;

const BOTS: [&str; 2] = ["@a:x.org", "@b:x.org"];
/// How often each of these happens.
const EVENTS: u8 = 2;
const USES: u8 = 2;
const FAILURES: u8 = 1;
/// A gap, a departure or a change of account.
const BREAKS: u8 = 1;

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// For each bot the number of the event that announces it.
type Announced = [Option<u8>; 2];

struct Room;

/// An update that sync has under way.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Update {
    Announced(usize, u8),
    Redacted(u8),
    /// Something was left out here.
    Gap,
}

#[derive(Clone, Debug)]
struct Request {
    ticket: u64,
    /// What the server said, once it has.
    answer: Option<Announced>,
    /// The bots sync brought news of since.
    overtaken: [bool; 2],
    /// Something was missed since, or this is no longer the room or the account that asked.
    void: bool,
}

#[derive(Clone, Debug)]
struct State {
    server: Announced,
    updates: VecDeque<Update>,
    record: Option<Record>,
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
    /// A bot announces itself, anew if it has done so before.
    Announce(usize),
    Redact(usize),
    /// Opens the room, the member list or the `!` menu, or presses a key in it.
    Use,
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

fn announced(bot: usize, event: u8) -> News {
    News::Announced(
        (BOT_EVENT.to_owned(), BOTS[bot].to_owned()),
        Announcement {
            event_id: Some(event.to_string()),
            is_bot: true,
            commands: None,
        },
    )
}

impl State {
    fn shown(&self) -> Announced {
        let known = self.record.as_ref().map(|record| record.bots().clone());
        BOTS.map(|bot| {
            let key = (BOT_EVENT.to_owned(), bot.to_owned());
            let event = known.as_ref()?.0.get(&key)?.event_id.as_ref()?;
            event.parse().ok()
        })
    }

    /// As `Core::ask_for_bots` does it.
    fn ask(&mut self) {
        let Some(record) = self.record.as_mut().filter(|_| self.joined) else {
            return;
        };
        if record.ask(self.tickets, self.now) {
            self.requests.push(Request {
                ticket: self.tickets,
                answer: None,
                overtaken: [false; 2],
                void: false,
            });
            self.tickets += 1;
        }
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
            actions.extend([Action::Announce(0), Action::Announce(1)]);
            actions.extend((0..2).filter_map(|b| state.server[b].map(|_| Action::Redact(b))));
        }
        if state.uses < USES {
            actions.push(Action::Use);
        }
        if state.open {
            actions.push(Action::Close);
        }
        if state.breaks < BREAKS {
            if state.joined {
                actions.push(Action::Leave);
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
            Action::Announce(bot) => {
                state.events += 1;
                state.server[bot] = Some(state.events);
                state.send(Update::Announced(bot, state.events));
            }
            Action::Redact(bot) => {
                state.events += 1;
                if let Some(event) = state.server[bot].take() {
                    state.send(Update::Redacted(event));
                }
            }
            Action::Use => {
                state.uses += 1;
                state.open = true;
                state.record.get_or_insert_default();
                state.ask();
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
                    (Update::Announced(bot, event), Some(record)) => {
                        record.hear(announced(bot, event));
                        (state.requests.iter_mut()).for_each(|r| r.overtaken[bot] = true);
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
                    .filter_map(|(bot, event)| Some(announced(bot, (*event)?)))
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
                "whoever looks at a room sees its bots",
                "◇□ (open ∧ joined ⇒ shown = server)",
                |_, s: &State| !s.open || !s.joined || s.shown() == s.server,
            ),
            Rule::step(
                "a late answer takes nothing back that sync brought",
                "□ (arrive(r) ∧ b ∈ r.overtaken ⇒ shown′[b] = shown[b])",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::Arrive(i) => (0..2).all(|bot| {
                        !before.requests[i].overtaken[bot]
                            || after.shown()[bot] == before.shown()[bot]
                    }),
                    _ => true,
                },
            ),
            Rule::step(
                "an answer from before a gap, a departure or another account is dropped",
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
fn a_rooms_bots_are_right_in_the_end() {
    check(&Room);
}
