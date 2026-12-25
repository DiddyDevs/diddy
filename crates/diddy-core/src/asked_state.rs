//! State events that the app asks the server for itself.
//!
//! Sliding sync brings only the state events the SDK asks for. What bots
//! announce (#916) and the image packs of a room are not among them, so the
//! store never has them. The server is asked for them
//! (`service/asked_state.rs`); later changes come as events of the timeline. An
//! answer and a change can pass each other on the way: what holds then is
//! decided here, and `spec.rs` checks it in every order.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::time::Duration;

use matrix_sdk::ruma::serde::Raw;
use serde_json::Value;

use crate::tasks::time::Instant;

/// How long the server is left alone after it did not answer.
pub(crate) const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Event type and state key: the room has one event of each.
pub(crate) type Key = (String, String);

/// What is kept of the events of some types; an event itself can be large.
pub(crate) trait Content: Clone + Debug + PartialEq + Send + Sync + 'static {
    const TYPES: &'static [&'static str];

    /// `None` for an event that says nothing (any more): a removed one is `{}`.
    fn read(key: &Key, sender: &str, content: Value) -> Option<Self>;
}

/// What an event changes about what is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum News<C> {
    Set {
        key: Key,
        event_id: Option<String>,
        content: Option<C>,
    },
    /// The event with this ID has lost its content.
    Redacted(String),
}

impl<C: Content> News<C> {
    /// `None` for an event of another type, which most are.
    pub(crate) fn read<T>(event: &Raw<T>) -> Option<Self> {
        let text = |field: &str| event.get_field::<String>(field).ok().flatten();
        let content = || event.get_field::<Value>("content").ok().flatten();
        let kind = text("type")?;
        if C::TYPES.contains(&&*kind) {
            let key = (kind, text("state_key")?);
            Some(Self::Set {
                content: C::read(&key, &text("sender")?, content()?),
                event_id: text("event_id"),
                key,
            })
        } else if kind == "m.room.redaction" {
            // In the content from room version 11 on.
            text("redacts")
                .or_else(|| Some(content()?["redacts"].as_str()?.to_owned()))
                .map(Self::Redacted)
        } else {
            None
        }
    }
}

/// The events of a room that say something, as far as they are known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Known<C>(BTreeMap<Key, (Option<String>, C)>);

impl<C> Default for Known<C> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<C> Known<C> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Key, &C)> {
        self.0.iter().map(|(key, (_, content))| (key, content))
    }

    fn set(&mut self, key: Key, event_id: Option<String>, content: Option<C>) {
        match content {
            Some(content) => self.0.insert(key, (event_id, content)),
            None => self.0.remove(&key),
        };
    }
}

/// From an earlier start, without the IDs of the events.
impl<C> FromIterator<(Key, C)> for Known<C> {
    fn from_iter<I: IntoIterator<Item = (Key, C)>>(contents: I) -> Self {
        let contents = contents.into_iter();
        Self(
            contents
                .map(|(key, content)| (key, (None, content)))
                .collect(),
        )
    }
}

/// The request under way.
#[derive(Clone, Debug)]
struct Asked {
    ticket: u64,
    /// Events redacted since: the answer may still have their content.
    redacted: BTreeSet<String>,
}

/// One room, with what it takes to keep it up to date.
#[derive(Clone, Debug)]
pub(crate) struct Record<C> {
    known: Known<C>,
    /// What sync brought since the last gap. That is never older than an
    /// answer: if the answer is ahead, sync brings the same a moment later.
    from_sync: BTreeSet<Key>,
    /// The server has answered, and sync has left nothing out since.
    complete: bool,
    asked: Option<Asked>,
    /// The server did not answer; it is not asked again before this.
    paused_until: Option<Instant>,
}

/// Starts with what is `known` from before, until the server has answered.
impl<C> From<Known<C>> for Record<C> {
    fn from(known: Known<C>) -> Self {
        Self {
            known,
            from_sync: BTreeSet::new(),
            complete: false,
            asked: None,
            paused_until: None,
        }
    }
}

impl<C: Content> Record<C> {
    pub(crate) fn known(&self) -> &Known<C> {
        &self.known
    }

    pub(crate) fn is_asking(&self) -> bool {
        self.asked.is_some()
    }

    /// Whether the server should be asked now.
    pub(crate) fn is_wanting(&self, now: Instant) -> bool {
        !self.complete && !self.is_asking() && self.paused_until.is_none_or(|until| until <= now)
    }

    /// Notes that the server is asked, with a number no other request has.
    /// `false` if it should not be.
    pub(crate) fn ask(&mut self, ticket: u64, now: Instant) -> bool {
        let wanting = self.is_wanting(now);
        if wanting {
            self.ask_again(ticket);
        }
        wanting
    }

    /// The same for a request that is made in any case. The answer to an
    /// earlier one is not needed any more.
    pub(crate) fn ask_again(&mut self, ticket: u64) {
        self.asked = Some(Asked {
            ticket,
            redacted: BTreeSet::new(),
        });
    }

    /// The server's answer to the request `ticket`, `None` if there was none.
    /// Ignored if something was missed since the request.
    pub(crate) fn answer(&mut self, ticket: u64, answer: Option<Vec<News<C>>>, now: Instant) {
        let Some(asked) = self.asked.take_if(|asked| asked.ticket == ticket) else {
            return;
        };
        let Some(events) = answer else {
            self.paused_until = Some(now + RETRY_AFTER);
            return;
        };
        self.known.0.retain(|key, _| self.from_sync.contains(key));
        for event in events {
            if let News::Set {
                key,
                event_id,
                content,
            } = event
                && !self.from_sync.contains(&key)
                && !(event_id.as_ref()).is_some_and(|id| asked.redacted.contains(id))
            {
                self.known.set(key, event_id, content);
            }
        }
        self.complete = true;
        self.paused_until = None;
    }

    /// Sync brought an event.
    pub(crate) fn hear(&mut self, news: News<C>) {
        match news {
            News::Set {
                key,
                event_id,
                content,
            } => {
                self.from_sync.insert(key.clone());
                self.known.set(key, event_id, content);
            }
            News::Redacted(id) => {
                (self.known.0).retain(|_, (event_id, _)| event_id.as_ref() != Some(&id));
                if let Some(asked) = &mut self.asked {
                    asked.redacted.insert(id);
                }
            }
        }
    }

    /// Sync left events out, or the room was left. What is known stays until
    /// the server is asked again; an answer under way may be older than what
    /// was left out.
    pub(crate) fn miss(&mut self) {
        self.from_sync.clear();
        self.complete = false;
        self.asked = None;
        self.paused_until = None;
    }
}

#[cfg(test)]
mod spec;
