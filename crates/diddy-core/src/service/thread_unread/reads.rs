//! What the watcher of the threads has read from the stores, kept until something may have
//! changed it.
//!
//! How far each thread is read, and its replies, are several queries per thread. A busy room has
//! the state computed again several times a second, mostly for messages and typing that concern no
//! thread at all.
//!
//! The SDK stores a change first and tells about it afterwards, and the watcher hears nothing
//! while it reads. So whatever is read too early is forgotten again once its [`News`] is there.
//! Where the news do not say what changed, everything is forgotten.

use std::collections::BTreeMap;
use std::sync::Arc;

use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::event_cache::{EventsOrigin, TimelineVectorDiffs};
use matrix_sdk::ruma::events::AnySyncEphemeralRoomEvent;
use matrix_sdk::ruma::events::receipt::{ReceiptEventContent, ReceiptThread};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{EventId, OwnedEventId, UserId};
use matrix_sdk::serde_helpers::extract_thread_root;
use matrix_sdk::sync::JoinedRoomUpdate;
use matrix_sdk_ui::eyeball_im::VectorDiff;

use crate::threads::ReplyInfo;

/// Something in the stores that may be different now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum News {
    /// Our receipts for the thread with this root, or the unthreaded ones.
    Receipt(Option<OwnedEventId>),
    /// An event came in, or a new version of it.
    Event {
        id: Option<OwnedEventId>,
        replies: Replies,
    },
    /// Nobody knows what.
    Everything,
}

/// The threads whose stored replies an event changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Replies {
    None,
    /// Those of the thread with this root.
    Of(OwnedEventId),
    /// Those of a thread the event does not name.
    Any,
}

impl News {
    /// The replies of the thread `root` changed.
    pub(super) fn of_thread(root: OwnedEventId) -> Self {
        Self::Event {
            id: None,
            replies: Replies::Of(root),
        }
    }

    fn of_event(event: &TimelineEvent) -> Self {
        // The SDK also stores the latest reply that comes with a thread's root.
        if event.bundled_latest_thread_event().is_some() {
            return Self::Everything;
        }
        let raw = event.raw();
        let kind = raw.get_field::<String>("type").ok().flatten();
        let replies = if let Some(root) = extract_thread_root(raw) {
            Replies::Of(root)
        } else if kind.as_deref() == Some("m.room.redaction") || super::is_redacted(raw) {
            // Neither says which thread the deleted message was in.
            Replies::Any
        } else {
            Replies::None
        };
        Self::Event {
            id: event.event_id().map(ToOwned::to_owned),
            replies,
        }
    }

    /// The receipts of the user `own`. Those of others change nothing here.
    fn of_ephemeral(event: &Raw<AnySyncEphemeralRoomEvent>, own: &UserId) -> Vec<Self> {
        let kind = event.get_field::<String>("type").ok().flatten();
        if kind.as_deref() != Some("m.receipt") {
            return Vec::new();
        }
        let Ok(Some(content)) = event.get_field::<ReceiptEventContent>("content") else {
            return vec![Self::Everything];
        };
        let by_user = content.0.values().flat_map(|by_type| by_type.values());
        by_user
            .filter_map(|by_user| by_user.get(own))
            .filter_map(|receipt| match &receipt.thread {
                ReceiptThread::Unthreaded => Some(Self::Receipt(None)),
                ReceiptThread::Thread(root) => Some(Self::Receipt(Some(root.clone()))),
                // The one for the main timeline covers no thread.
                _ => None,
            })
            .collect()
    }

    /// What a sync response for the room brought.
    pub(super) fn of_sync(update: &JoinedRoomUpdate, own: &UserId) -> Vec<Self> {
        if update.timeline.limited {
            return vec![Self::Everything];
        }
        let events = update.timeline.events.iter().map(Self::of_event);
        let receipts = update.ephemeral.iter();
        events
            .chain(receipts.flat_map(|event| Self::of_ephemeral(event, own)))
            .collect()
    }

    /// What changed in the events of the room. Messages sent from here are in no sync response
    /// before they are stored.
    pub(super) fn of_diffs(update: &TimelineVectorDiffs) -> Vec<Self> {
        // Older events were loaded, messages were decrypted late, or the cache was emptied.
        if !matches!(update.origin, EventsOrigin::Sync) {
            return vec![Self::Everything];
        }
        let news = update.diffs.iter().flat_map(|diff| match diff {
            VectorDiff::Append { values } => values.iter().map(Self::of_event).collect::<Vec<_>>(),
            VectorDiff::PushBack { value }
            | VectorDiff::PushFront { value }
            | VectorDiff::Insert { value, .. }
            | VectorDiff::Set { value, .. } => vec![Self::of_event(value)],
            VectorDiff::Clear | VectorDiff::Reset { .. } => vec![Self::Everything],
            // They leave memory, not the store.
            VectorDiff::PopBack
            | VectorDiff::PopFront
            | VectorDiff::Remove { .. }
            | VectorDiff::Truncate { .. } => Vec::new(),
        });
        news.collect()
    }
}

/// How far the receipts for one thread, or the unthreaded ones, cover.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ReadUpTo {
    /// Time of the newest event they point at.
    ms: Option<u64>,
    /// The events among them that are not stored, so that their time is a guess.
    missing: Vec<OwnedEventId>,
}

impl ReadUpTo {
    /// Adds a receipt that was sent at `sent_ms` and points at the event `id` of `event_ms`.
    pub(super) fn add(&mut self, id: OwnedEventId, event_ms: Option<u64>, sent_ms: Option<u64>) {
        if event_ms.is_none() {
            self.missing.push(id);
        }
        // Without the event, the time the receipt was sent is the best
        // guess: it covers nothing that came later.
        self.ms = self.ms.max(event_ms.or(sent_ms));
    }

    pub(super) fn ms(&self) -> Option<u64> {
        self.ms
    }

    fn waits_for(&self, id: Option<&EventId>) -> bool {
        id.is_some_and(|id| self.missing.iter().any(|missing| missing == id))
    }
}

/// What was read, by the root of the thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct StoreReads {
    /// `None` for the unthreaded receipts.
    receipts: BTreeMap<Option<OwnedEventId>, ReadUpTo>,
    replies: BTreeMap<OwnedEventId, Arc<[ReplyInfo]>>,
}

impl StoreReads {
    /// Forgets what may be different now. Returns whether anything was.
    pub(super) fn hear(&mut self, news: &News) -> bool {
        let before = self.receipts.len() + self.replies.len();
        match news {
            News::Receipt(thread) => {
                self.receipts.remove(thread);
            }
            News::Event { id, replies } => {
                let id = id.as_deref();
                self.receipts.retain(|_, read| !read.waits_for(id));
                match replies {
                    Replies::None => {}
                    Replies::Of(root) => {
                        self.replies.remove(root);
                    }
                    Replies::Any => self.replies.clear(),
                }
            }
            News::Everything => *self = Self::default(),
        }
        self.receipts.len() + self.replies.len() < before
    }

    /// `None` if the stores have to be asked.
    pub(super) fn receipt(&self, thread: &Option<OwnedEventId>) -> Option<&ReadUpTo> {
        self.receipts.get(thread)
    }

    pub(super) fn keep_receipt(&mut self, thread: Option<OwnedEventId>, read: ReadUpTo) {
        self.receipts.insert(thread, read);
    }

    /// `None` if the store has to be asked.
    pub(super) fn replies(&self, root: &EventId) -> Option<Arc<[ReplyInfo]>> {
        self.replies.get(root).cloned()
    }

    pub(super) fn keep_replies(&mut self, root: OwnedEventId, replies: Arc<[ReplyInfo]>) {
        self.replies.insert(root, replies);
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{owned_event_id, user_id};
    use serde_json::{Value, json};

    use super::*;

    fn event(json: &Value) -> TimelineEvent {
        TimelineEvent::from_plaintext(Raw::new(json).expect("JSON").cast_unchecked())
    }

    fn message(id: &str) -> Value {
        json!({
            "type": "m.room.message", "event_id": id, "sender": "@a:x", "origin_server_ts": 1,
            "content": { "msgtype": "m.text", "body": "hi" },
        })
    }

    fn reply(id: &str, root: &str) -> Value {
        let mut reply = message(id);
        reply["content"]["m.relates_to"] = json!({ "rel_type": "m.thread", "event_id": root });
        reply
    }

    fn receipts(content: &Value) -> Raw<AnySyncEphemeralRoomEvent> {
        let event = json!({ "type": "m.receipt", "content": content });
        Raw::new(&event).expect("JSON").cast_unchecked()
    }

    fn plain(id: &str) -> News {
        News::Event {
            id: EventId::parse(id).ok(),
            replies: Replies::None,
        }
    }

    #[test]
    fn an_event_says_whose_replies_change() {
        assert_eq!(News::of_event(&event(&message("$1:x"))), plain("$1:x"));

        let replies = |json: &Value| match News::of_event(&event(json)) {
            News::Event { replies, .. } => Some(replies),
            _ => None,
        };
        let root = owned_event_id!("$root:x");
        assert_eq!(replies(&reply("$1:x", "$root:x")), Some(Replies::Of(root)));

        let redaction = json!({
            "type": "m.room.redaction", "event_id": "$2:x", "sender": "@a:x",
            "origin_server_ts": 1, "redacts": "$1:x", "content": { "redacts": "$1:x" },
        });
        assert_eq!(replies(&redaction), Some(Replies::Any));
        let mut redacted = message("$1:x");
        redacted["content"] = json!({});
        redacted["unsigned"] = json!({ "redacted_because": redaction });
        assert_eq!(replies(&redacted), Some(Replies::Any));

        let mut root = message("$root:x");
        root["unsigned"]["m.relations"]["m.thread"] = json!({
            "latest_event": reply("$1:x", "$root:x"), "count": 1,
            "current_user_participated": false,
        });
        assert_eq!(News::of_event(&event(&root)), News::Everything);
    }

    #[test]
    fn only_our_receipts_for_threads_are_news() {
        let me = user_id!("@me:x");
        let heard = |content: Value| News::of_ephemeral(&receipts(&content), me);
        let others =
            json!({ "$1:x": { "m.read": { "@a:x": { "ts": 1, "thread_id": "$root:x" } } } });
        assert_eq!(heard(others), []);
        let main = json!({ "$1:x": { "m.read": { "@me:x": { "ts": 1, "thread_id": "main" } } } });
        assert_eq!(heard(main), []);

        let root = owned_event_id!("$root:x");
        let ours = json!({
            "$1:x": { "m.read": { "@me:x": { "ts": 1 } } },
            "$2:x": { "m.read.private": { "@me:x": { "ts": 1, "thread_id": "$root:x" } } },
        });
        let both = [News::Receipt(None), News::Receipt(Some(root))];
        assert_eq!(heard(ours), both);
        assert_eq!(heard(json!("?")), [News::Everything]);

        let typing = json!({ "type": "m.typing", "content": { "user_ids": ["@me:x"] } });
        let typing = Raw::new(&typing).expect("JSON").cast_unchecked();
        assert_eq!(News::of_ephemeral(&typing, me), []);
    }

    #[test]
    fn a_gap_in_sync_leaves_nothing_certain() {
        let mut update = JoinedRoomUpdate::default();
        update.timeline.events = vec![event(&message("$1:x"))];
        let me = user_id!("@me:x");
        assert_eq!(News::of_sync(&update, me), [plain("$1:x")]);
        update.timeline.limited = true;
        assert_eq!(News::of_sync(&update, me), [News::Everything]);
    }

    #[test]
    fn older_events_leave_nothing_certain() {
        let changed = |origin, diff| {
            News::of_diffs(&TimelineVectorDiffs {
                diffs: vec![diff],
                origin,
            })
        };
        let pushed = || VectorDiff::PushBack {
            value: event(&message("$1:x")),
        };
        assert_eq!(changed(EventsOrigin::Sync, pushed()), [plain("$1:x")]);
        let removed = VectorDiff::Remove { index: 0 };
        assert_eq!(changed(EventsOrigin::Sync, removed), []);
        for (origin, diff) in [
            (EventsOrigin::Pagination, pushed()),
            (EventsOrigin::Cache, pushed()),
            (EventsOrigin::Sync, VectorDiff::Clear),
        ] {
            assert_eq!(changed(origin, diff), [News::Everything]);
        }
    }
}
