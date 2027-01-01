//! What happens in the rooms, as programs wait for it: the last events with a mark to go on from,
//! so that nothing is lost between two questions.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

/// How many events are kept for those who ask later.
const KEPT: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A message, a file or a poll.
    Message,
    Reaction,
    /// A message has a new text.
    Edit,
    /// A message was deleted.
    Deletion,
    /// Somebody calls, or started a call in a room.
    Call,
    /// That call is over or was answered.
    CallEnded,
    /// The account was invited to a room.
    Invite,
    /// The homeserver ended the session: somebody has to sign in again.
    SignedOut,
}

impl EventKind {
    pub const ALL: [Self; 8] = [
        Self::Message,
        Self::Reaction,
        Self::Edit,
        Self::Deletion,
        Self::Call,
        Self::CallEnded,
        Self::Invite,
        Self::SignedOut,
    ];

    /// As it is written in JSON and on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Reaction => "reaction",
            Self::Edit => "edit",
            Self::Deletion => "deletion",
            Self::Call => "call",
            Self::CallEnded => "call_ended",
            Self::Invite => "invite",
            Self::SignedOut => "signed_out",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Pass it as `after` to go on from here.
    pub cursor: String,
    pub kind: EventKind,
    /// The Matrix ID of the account it happened to.
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_name: Option<String>,
    /// The signed-in user is named, or it is a direct chat.
    #[serde(default)]
    pub for_me: bool,
    /// The signed-in user did it, here or on another device.
    #[serde(default)]
    pub own: bool,
    /// The message, or what is known of the call or the invite.
    pub data: Value,
    /// Something before this event is missing: read the room to catch up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gap: bool,
}

/// Which events somebody waits for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Filter {
    /// Only this room: its ID, address or exact name.
    pub room: Option<String>,
    /// Only what names the account, and what comes in direct chats.
    pub for_me: bool,
    /// Only what this user does (Matrix ID).
    pub from: Option<String>,
    /// Only these kinds; without any all of them.
    pub kinds: Vec<EventKind>,
    /// Also what the account itself does.
    pub include_own: bool,
}

impl Filter {
    /// `room` has to be a room ID by now.
    pub fn matches(&self, event: &Event) -> bool {
        let sender = event.data.get("sender_id").and_then(Value::as_str);
        (self.include_own || !event.own)
            && (!self.for_me || event.for_me)
            && (self.kinds.is_empty() || self.kinds.contains(&event.kind))
            && self.from.as_deref().is_none_or(|from| sender == Some(from))
            && self
                .room
                .as_deref()
                .is_none_or(|room| event.room_id.as_deref() == Some(room))
    }
}

/// The last events, numbered.
struct Log {
    /// Tells this process from the one before: its numbers mean nothing here.
    name: String,
    next: u64,
    events: VecDeque<Arc<Event>>,
}

impl Log {
    /// The number a cursor stands for; `None` for one of another process.
    fn number(&self, cursor: &str) -> Option<u64> {
        let (name, number) = cursor.rsplit_once('-')?;
        number.parse().ok().filter(|_| name == self.name)
    }

    fn first(&self) -> u64 {
        self.next - self.events.len() as u64
    }

    /// The events from number `from` on, and whether some of them are gone.
    fn since(&self, from: u64) -> (impl Iterator<Item = (u64, &Arc<Event>)>, bool) {
        let first = self.first();
        let skip = usize::try_from(from.saturating_sub(first)).unwrap_or(usize::MAX);
        let numbered = (first..).zip(self.events.iter()).skip(skip);
        (numbered, from < first)
    }
}

/// Where the events go and where they are waited for.
pub struct Events {
    log: Mutex<Log>,
    news: watch::Sender<u64>,
}

impl Events {
    pub fn new(name: String) -> Self {
        Self {
            log: Mutex::new(Log {
                name,
                next: 0,
                events: VecDeque::new(),
            }),
            news: watch::Sender::new(0),
        }
    }

    fn log(&self) -> MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds an event; its cursor is filled in here.
    pub fn push(&self, mut event: Event) {
        let mut log = self.log();
        event.cursor = format!("{}-{}", log.name, log.next + 1);
        log.next += 1;
        log.events.push_back(Arc::new(event));
        if log.events.len() > KEPT {
            log.events.pop_front();
        }
        self.news.send_replace(log.next);
    }

    /// Follows the events that match, from `after` on or from now.
    pub fn follow(self: &Arc<Self>, filter: Filter, after: Option<&str>) -> Follower {
        let log = self.log();
        let (at, lost) = match after {
            None => (log.next, false),
            // Everything there is, and word that it may not be all.
            Some(cursor) => log
                .number(cursor)
                .map_or((log.first(), true), |at| (at, false)),
        };
        Follower {
            news: self.news.subscribe(),
            events: self.clone(),
            filter,
            at,
            lost,
        }
    }
}

pub struct Follower {
    events: Arc<Events>,
    news: watch::Receiver<u64>,
    filter: Filter,
    at: u64,
    lost: bool,
}

impl Follower {
    /// The events that match and are here already, `most` at a time.
    pub fn take(&mut self, most: usize) -> Vec<Event> {
        self.news.mark_unchanged();
        let log = self.events.log();
        let mut found = Vec::new();
        let (events, gone) = log.since(self.at);
        self.lost |= gone;
        let mut at = log.next;
        for (number, event) in events {
            if found.len() == most {
                at = number;
                break;
            }
            if self.filter.matches(event) {
                let mut event = Event::clone(event);
                event.gap |= std::mem::take(&mut self.lost);
                found.push(event);
            }
        }
        self.at = at;
        found
    }

    /// Waits until there may be more.
    pub async fn more(&mut self) {
        // The sender lives as long as `events`.
        let _ = self.news.changed().await;
    }

    /// What to go on from after the events taken so far.
    pub fn cursor(&self) -> String {
        format!("{}-{}", self.events.log().name, self.at)
    }

    /// Whether something was lost that no event has told of yet.
    pub fn lost(&self) -> bool {
        self.lost
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn event(room: &str, text: &str) -> Event {
        Event {
            cursor: String::new(),
            kind: EventKind::Message,
            account: "@me:x".into(),
            room_id: Some(room.into()),
            room_name: None,
            for_me: false,
            own: false,
            data: json!({ "sender_id": "@anna:x", "text": text }),
            gap: false,
        }
    }

    fn events() -> Arc<Events> {
        Arc::new(Events::new("a1".into()))
    }

    fn texts(events: &[Event]) -> Vec<&str> {
        events
            .iter()
            .map(|e| e.data["text"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn a_kind_is_called_as_it_is_written() {
        for kind in EventKind::ALL {
            assert_eq!(serde_json::to_value(kind).unwrap(), json!(kind.name()));
        }
    }

    #[test]
    fn nothing_is_lost_between_two_questions() {
        let events = events();
        events.push(event("!r", "before"));
        let mut first = events.follow(Filter::default(), None);
        assert!(first.take(10).is_empty());
        events.push(event("!r", "one"));
        let cursor = first.cursor();
        events.push(event("!r", "two"));
        let mut second = events.follow(Filter::default(), Some(&cursor));
        assert_eq!(texts(&second.take(10)), ["one", "two"]);
        assert!(second.take(10).is_empty());
        // Also from the cursor of an event.
        events.push(event("!r", "three"));
        let mut all = events.follow(Filter::default(), Some("a1-0"));
        let page = all.take(3);
        assert_eq!(texts(&page), ["before", "one", "two"]);
        let mut rest = events.follow(Filter::default(), Some(&page[2].cursor));
        assert_eq!(texts(&rest.take(3)), ["three"]);
        assert_eq!(texts(&all.take(3)), ["three"]);
    }

    #[test]
    fn a_cursor_of_another_process_or_too_old_says_that_something_is_missing() {
        let events = events();
        events.push(event("!r", "one"));
        let mut other = events.follow(Filter::default(), Some("zz-17"));
        let found = other.take(10);
        assert!(found[0].gap);
        assert!(!other.lost());
        for _ in 0..=KEPT {
            events.push(event("!r", "x"));
        }
        let mut old = events.follow(Filter::default(), Some("a1-0"));
        let found = old.take(2);
        assert!(found[0].gap && !found[1].gap);
    }

    #[test]
    fn a_filter_lets_through_what_was_asked_for() {
        let mine = Event {
            own: true,
            ..event("!r", "mine")
        };
        let direct = Event {
            for_me: true,
            ..event("!s", "direct")
        };
        let other = event("!r", "other");
        let passes = |filter: Filter| [&mine, &direct, &other].map(|event| filter.matches(event));
        let any = Filter::default();
        assert_eq!(passes(any.clone()), [false, true, true]);
        let own = Filter {
            include_own: true,
            ..any.clone()
        };
        assert_eq!(passes(own), [true, true, true]);
        let for_me = Filter {
            for_me: true,
            ..any.clone()
        };
        assert_eq!(passes(for_me), [false, true, false]);
        let room = Filter {
            room: Some("!r".into()),
            from: Some("@anna:x".into()),
            ..any.clone()
        };
        assert_eq!(passes(room), [false, false, true]);
        let calls = Filter {
            kinds: vec![EventKind::Call],
            ..any
        };
        assert_eq!(passes(calls), [false; 3]);
    }

    #[tokio::test]
    async fn who_waits_is_woken() {
        let events = events();
        let mut waiting = events.follow(Filter::default(), None);
        assert!(waiting.take(1).is_empty());
        events.push(event("!r", "now"));
        waiting.more().await;
        assert_eq!(texts(&waiting.take(1)), ["now"]);
    }
}
