//! What is shown of the threads is what the stores say, in every order in which events and receipts
//! come in, older events are loaded, messages are deleted and news get lost.

use std::collections::VecDeque;

use diddy_spec::{Model, Rule, check};
use matrix_sdk::ruma::user_id;
use serde_json::{Value, json};

use super::*;

const ROOTS: [&str; 2] = ["$a:x", "$b:x"];
/// A reply in each thread and a message outside of them, each with its thread. An event's time is
/// its place here.
const EVENTS: [(&str, Option<usize>); 3] = [("$1:x", Some(0)), ("$2:x", Some(1)), ("$3:x", None)];
/// When receipts are sent: after every event.
const SENT: u64 = 9;

struct Room {
    /// How often something happens in the room.
    changes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stored {
    No,
    Yes,
    Redacted,
}

/// What the watcher shows: the time of the unthreaded receipt and of the one of each thread, and
/// the times of the replies of each thread.
type Shown = ([Option<u64>; 3], [Vec<u64>; 2]);

#[derive(Clone, Debug)]
struct State {
    events: [Stored; EVENTS.len()],
    /// The events our receipts point at, the unthreaded one first.
    receipts: [Option<usize>; 3],
    /// What the watcher has not heard yet, and the event if it is only that one.
    news: VecDeque<(Option<usize>, Vec<News>)>,
    reads: StoreReads,
    /// The watcher is going to look again.
    due: bool,
    shown: Shown,
    changes: usize,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// Sync brings the event.
    Sync(usize),
    /// The event is loaded with older ones, or after a gap.
    Load(usize),
    Redact(usize),
    /// Another device reads up to the event, which may not be here yet.
    Receipt(usize, usize),
    /// The watcher lags behind and misses the oldest news.
    Lag,
    Hear,
    Look,
}

fn id(text: &str) -> OwnedEventId {
    EventId::parse(text).expect("an event ID")
}

/// The root of the thread whose receipt is at `place`.
fn thread(place: usize) -> Option<OwnedEventId> {
    Some(id(ROOTS[place.checked_sub(1)?]))
}

fn time(event: usize) -> u64 {
    event as u64
}

fn sync(event: &Value) -> Vec<News> {
    let raw = Raw::new(event).expect("JSON").cast_unchecked();
    let mut update = JoinedRoomUpdate::default();
    update.timeline.events = vec![TimelineEvent::from_plaintext(raw)];
    News::of_sync(&update, user_id!("@me:x"))
}

fn arrives(event: usize) -> Vec<News> {
    let (id, thread) = EVENTS[event];
    let mut content = json!({ "msgtype": "m.text", "body": "hi" });
    if let Some(thread) = thread {
        content["m.relates_to"] = json!({ "rel_type": "m.thread", "event_id": ROOTS[thread] });
    }
    sync(&json!({
        "type": "m.room.message", "event_id": id, "sender": "@ada:x",
        "origin_server_ts": time(event), "content": content,
    }))
}

fn redaction(event: usize) -> Vec<News> {
    sync(&json!({
        "type": "m.room.redaction", "event_id": "$redaction:x", "sender": "@ada:x",
        "origin_server_ts": SENT, "redacts": EVENTS[event].0, "content": {},
    }))
}

fn receipt(place: usize, event: usize) -> Vec<News> {
    let mut receipt = json!({ "ts": SENT });
    if let Some(root) = thread(place) {
        receipt["thread_id"] = json!(root);
    }
    let (target, _) = EVENTS[event];
    let content = json!({ target: { "m.read": { "@me:x": receipt } } });
    let raw = Raw::new(&json!({ "type": "m.receipt", "content": content }));
    let update = JoinedRoomUpdate {
        ephemeral: vec![raw.expect("JSON").cast_unchecked()],
        ..Default::default()
    };
    News::of_sync(&update, user_id!("@me:x"))
}

impl State {
    fn stored_receipt(&self, place: usize) -> ReadUpTo {
        let mut read = ReadUpTo::default();
        if let Some(event) = self.receipts[place] {
            let there = self.events[event] != Stored::No;
            let event_ms = there.then(|| time(event));
            read.add(id(EVENTS[event].0), event_ms, Some(SENT));
        }
        read
    }

    fn stored_replies(&self, root: usize) -> Arc<[ReplyInfo]> {
        let there =
            |event: &usize| EVENTS[*event].1 == Some(root) && self.events[*event] == Stored::Yes;
        let replies = (0..EVENTS.len()).filter(there).map(|event| ReplyInfo {
            timestamp_ms: time(event),
            is_own: false,
            is_mention: false,
        });
        replies.collect()
    }

    /// What the watcher would show if it kept nothing.
    fn stored(&self) -> Shown {
        (
            [0, 1, 2].map(|place| self.stored_receipt(place).ms()),
            [0, 1].map(|root| times(&self.stored_replies(root))),
        )
    }

    /// As `Watch::receipt_time` and `Watch::stored_replies` do it.
    fn look(&mut self) {
        for place in 0..3 {
            let root = thread(place);
            if self.reads.receipt(&root).is_none() {
                let read = self.stored_receipt(place);
                self.reads.keep_receipt(root.clone(), read);
            }
            self.shown.0[place] = self.reads.receipt(&root).and_then(ReadUpTo::ms);
        }
        for (place, root) in ROOTS.into_iter().enumerate() {
            let replies = self.reads.replies(&id(root)).unwrap_or_else(|| {
                let replies = self.stored_replies(place);
                self.reads.keep_replies(id(root), replies.clone());
                replies
            });
            self.shown.1[place] = times(&replies);
        }
    }
}

fn times(replies: &[ReplyInfo]) -> Vec<u64> {
    replies.iter().map(|reply| reply.timestamp_ms).collect()
}

impl Model for Room {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            events: [Stored::No; EVENTS.len()],
            receipts: [None; 3],
            news: VecDeque::new(),
            reads: StoreReads::default(),
            due: true,
            shown: Shown::default(),
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.changes < self.changes {
            for (event, (_, root)) in EVENTS.into_iter().enumerate() {
                match s.events[event] {
                    Stored::No => actions.extend([Action::Sync(event), Action::Load(event)]),
                    Stored::Yes if root.is_some() => actions.push(Action::Redact(event)),
                    Stored::Yes | Stored::Redacted => {}
                }
                let places = std::iter::once(0).chain(root.map(|root| root + 1));
                let moves = places.filter(|place| s.receipts[*place] != Some(event));
                actions.extend(moves.map(|place| Action::Receipt(place, event)));
            }
            if !s.news.is_empty() {
                actions.push(Action::Lag);
            }
        }
        if !s.news.is_empty() {
            actions.push(Action::Hear);
        }
        if s.due {
            actions.push(Action::Look);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Hear | Action::Look)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        // What changes is stored before there is news of it.
        s.changes += usize::from(!self.must_happen(action));
        match *action {
            Action::Sync(event) => {
                s.events[event] = Stored::Yes;
                s.news.push_back((Some(event), arrives(event)));
            }
            Action::Load(event) => {
                s.events[event] = Stored::Yes;
                s.news.push_back((None, vec![News::Everything]));
            }
            Action::Redact(event) => {
                s.events[event] = Stored::Redacted;
                s.news.push_back((None, redaction(event)));
            }
            Action::Receipt(place, event) => {
                s.receipts[place] = Some(event);
                s.news.push_back((None, receipt(place, event)));
            }
            Action::Lag => s.news[0] = (None, vec![News::Everything]),
            Action::Hear => {
                let (_, news) = s.news.pop_front().expect("there is news");
                for news in &news {
                    s.due |= s.reads.hear(news);
                }
            }
            Action::Look => {
                s.due = false;
                s.look();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "what is shown is what the stores say",
                "◇□ shown = stored",
                |_, s: &State| s.shown == s.stored(),
            ),
            Rule::step(
                "a message outside of threads has nothing read again",
                "□ (hear(m) ∧ thread(m) = ∅ ∧ (∀ r ∈ receipts: m ∉ missing(r)) ⇒ reads′ = reads)",
                |_, before: &State, action: &Action, after: &State| {
                    let Some(event) = heard(before, *action) else {
                        return true;
                    };
                    let (message, thread) = EVENTS[event];
                    let message = id(message);
                    let mut receipts = before.reads.receipts.values();
                    thread.is_some()
                        || receipts.any(|read| read.waits_for(Some(&message)))
                        || after.reads == before.reads
                },
            ),
            Rule::step(
                "a reply has only its own thread read again",
                "□ (hear(m) ∧ thread(m) = t ⇒ ∀ u ≠ t: replies′(u) = replies(u))",
                |_, before: &State, action: &Action, after: &State| {
                    let Some(thread) = heard(before, *action).and_then(|event| EVENTS[event].1)
                    else {
                        return true;
                    };
                    let other = id(ROOTS[1 - thread]);
                    after.reads.replies(&other) == before.reads.replies(&other)
                },
            ),
            Rule::possible(
                "a receipt is shown before its event is there",
                "∃◇ ∃ t: shown(t) = sent",
                |_, s: &State| s.shown.0.contains(&Some(SENT)),
            ),
        ]
    }

    fn show(&self, s: &State) -> String {
        format!("shown {:?}, the stores say {:?}", s.shown, s.stored())
    }
}

/// The event the watcher hears of with `action`.
fn heard(before: &State, action: Action) -> Option<usize> {
    let hears = matches!(action, Action::Hear);
    before.news.front().filter(|_| hears)?.0
}

#[test]
fn threads_show_what_is_stored_without_reading_it_every_time() {
    check(&Room { changes: 3 });
}
