//! The threads of a room as the server lists them (`/threads`), with the
//! replies that come in while the room is open.
//!
//! The SDK has a `ThreadListService` for this, but it keeps only what a
//! message says and not how it was encrypted. Asking a second time for that
//! would let a server answer differently, so a message and its mark are taken
//! from one answer here.

use std::sync::{Mutex, MutexGuard, PoisonError};

use futures_util::future::join_all;
use matrix_sdk::Room;
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::event_cache::{EventsOrigin, TimelineVectorDiffs};
use matrix_sdk::room::ListThreadsOptions;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedUserId};
use matrix_sdk::serde_helpers::extract_thread_root;
use matrix_sdk_ui::eyeball_im::VectorDiff;
use matrix_sdk_ui::timeline::TimelineItemContent;

use crate::trust;

/// The first message of a thread, or its latest reply.
#[derive(Clone, Debug)]
pub(super) struct Message {
    pub(super) event_id: OwnedEventId,
    pub(super) sender: OwnedUserId,
    pub(super) sent_ms: u64,
    /// `None` for what a timeline would not show.
    pub(super) content: Option<TimelineItemContent>,
    pub(super) encrypted: bool,
    pub(super) trust: trust::Known,
}

impl Message {
    async fn read(room: &Room, event: TimelineEvent) -> Option<Self> {
        Some(Self {
            event_id: event.event_id()?.to_owned(),
            sender: event.sender()?,
            sent_ms: event.timestamp()?.0.into(),
            encrypted: event.encryption_info().is_some() || event.kind.is_utd(),
            trust: trust::known(room, &event).await,
            content: TimelineItemContent::from_event(room, event).await,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct Thread {
    pub(super) root: Message,
    pub(super) latest: Option<Message>,
    /// Replies, not counting the root.
    pub(super) replies: u32,
}

impl Thread {
    async fn read(room: &Room, root: TimelineEvent) -> Option<Self> {
        let (latest, replies) = match root.thread_summary_with_latest_event() {
            Some((summary, latest)) => (Message::read(room, latest).await, summary.num_replies),
            None => (None, 0),
        };
        Some(Self {
            root: Message::read(room, root).await?,
            latest,
            replies,
        })
    }
}

/// What was loaded so far.
#[derive(Clone, Debug, Default)]
struct Loaded {
    threads: Vec<Thread>,
    /// Where the next page starts; `None` before the first and after the last.
    next: Option<String>,
    complete: bool,
}

impl Loaded {
    /// Takes over the page after `from`, or the first one.
    fn add(&mut self, from: Option<&str>, page: Vec<Thread>, next: Option<String>) {
        if from.is_none() {
            self.threads.clear();
        }
        // A thread that got a reply moves to the front, so what was the last
        // thread of a page can be the first of the next one as well.
        for thread in page {
            let known = |old: &Thread| old.root.event_id == thread.root.event_id;
            if !self.threads.iter().any(known) {
                self.threads.push(thread);
            }
        }
        self.complete = next.is_none();
        self.next = next;
    }

    /// Whether the list shows the message `id`, or a new reply to `root`.
    fn concerns(&self, id: &EventId, root: Option<&EventId>) -> bool {
        self.threads.iter().any(|thread| {
            let latest = thread.latest.as_ref().map(|latest| &*latest.event_id);
            [Some(&*thread.root.event_id), latest].contains(&Some(id))
                || root == Some(&thread.root.event_id)
        })
    }

    /// Takes over a message the list shows, in its newest version (decrypted,
    /// deleted), or a new reply to `root`.
    fn hear(&mut self, message: Message, root: Option<&EventId>) {
        for thread in &mut self.threads {
            if thread.root.event_id == message.event_id {
                thread.root = message;
                return;
            }
            let shown = |latest: &&mut Message| latest.event_id == message.event_id;
            if let Some(latest) = thread.latest.as_mut().filter(shown) {
                *latest = message;
                return;
            }
            if root == Some(&thread.root.event_id) {
                thread.latest = Some(message);
                thread.replies = thread.replies.saturating_add(1);
                return;
            }
        }
    }
}

pub(super) struct ThreadList {
    room: Room,
    loaded: Mutex<Loaded>,
}

impl ThreadList {
    pub(super) fn new(room: Room) -> Self {
        Self {
            room,
            loaded: Mutex::default(),
        }
    }

    fn loaded(&self) -> MutexGuard<'_, Loaded> {
        self.loaded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn threads(&self) -> Vec<Thread> {
        self.loaded().threads.clone()
    }

    pub(super) fn has_more(&self) -> bool {
        !self.loaded().complete
    }

    /// Loads the next page, or starts over with the first one. Until that is
    /// there the list stays as it is.
    pub(super) async fn load(&self, from_start: bool) -> matrix_sdk::Result<()> {
        let from = {
            let loaded = self.loaded();
            if loaded.complete && !from_start {
                return Ok(());
            }
            loaded.next.clone().filter(|_| !from_start)
        };
        let options = ListThreadsOptions {
            from: from.clone(),
            ..Default::default()
        };
        let page = self.room.list_threads(options).await?;
        let threads = page.chunk.into_iter();
        let threads = join_all(threads.map(|root| Thread::read(&self.room, root))).await;
        self.loaded().add(
            from.as_deref(),
            threads.into_iter().flatten().collect(),
            page.prev_batch_token,
        );
        Ok(())
    }

    /// Takes over what the room's events say about the threads. Returns
    /// whether the list shows any of it.
    pub(super) async fn update(&self, update: TimelineVectorDiffs) -> bool {
        // Older replies come in too, when somebody scrolls up.
        let new = matches!(update.origin, EventsOrigin::Sync);
        let mut changed = false;
        for diff in update.diffs {
            let (events, new) = match diff {
                VectorDiff::Append { values } | VectorDiff::Reset { values } => {
                    (values.into_iter().collect(), new)
                }
                VectorDiff::PushBack { value }
                | VectorDiff::PushFront { value }
                | VectorDiff::Insert { value, .. } => (vec![value], new),
                VectorDiff::Set { value, .. } => (vec![value], false),
                VectorDiff::Clear
                | VectorDiff::PopBack
                | VectorDiff::PopFront
                | VectorDiff::Remove { .. }
                | VectorDiff::Truncate { .. } => continue,
            };
            changed |= self.hear(events, new).await;
        }
        changed
    }

    /// `new` for events that were just sent, not only read again.
    pub(super) async fn hear(&self, events: Vec<TimelineEvent>, new: bool) -> bool {
        let mut changed = false;
        for event in events {
            let root = extract_thread_root(event.raw()).filter(|_| new);
            let concerned = |id| self.loaded().concerns(id, root.as_deref());
            if !event.event_id().is_some_and(concerned) {
                continue;
            }
            if let Some(message) = Message::read(&self.room, event).await {
                self.loaded().hear(message, root.as_deref());
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{owned_event_id, user_id};

    use super::*;

    fn message(id: &str, sent_ms: u64) -> Message {
        Message {
            event_id: EventId::parse(id).unwrap(),
            sender: user_id!("@a:x").to_owned(),
            sent_ms,
            content: None,
            encrypted: false,
            trust: trust::Known::Fixed(None),
        }
    }

    fn thread(root: &str, latest: &str) -> Thread {
        Thread {
            root: message(root, 1),
            latest: Some(message(latest, 2)),
            replies: 1,
        }
    }

    /// The root, the latest reply, its time and how many there are.
    fn shown(loaded: &Loaded) -> Vec<(&str, &str, u64, u32)> {
        let threads = loaded.threads.iter().map(|thread| {
            let latest = thread.latest.as_ref().unwrap();
            let (root, reply) = (&thread.root.event_id, &latest.event_id);
            (
                root.as_str(),
                reply.as_str(),
                latest.sent_ms,
                thread.replies,
            )
        });
        threads.collect()
    }

    #[test]
    fn pages_follow_each_other_without_repeating_a_thread() {
        let mut loaded = Loaded::default();
        assert!(!loaded.complete);
        let page = vec![thread("$a", "$1"), thread("$b", "$2")];
        loaded.add(None, page, Some("next".into()));
        assert!(!loaded.complete);
        // Another thread came to the front meanwhile.
        loaded.add(
            Some("next"),
            vec![thread("$b", "$2"), thread("$c", "$3")],
            None,
        );
        assert!(loaded.complete);
        let roots: Vec<_> = shown(&loaded).iter().map(|thread| thread.0).collect();
        assert_eq!(roots, ["$a", "$b", "$c"]);

        loaded.add(None, vec![thread("$d", "$4")], Some("next".into()));
        assert_eq!(shown(&loaded), [("$d", "$4", 2, 1)]);
        assert!(!loaded.complete);
    }

    #[test]
    fn a_new_reply_counts_and_another_version_of_one_does_not() {
        let mut loaded = Loaded::default();
        loaded.add(None, vec![thread("$a", "$1"), thread("$b", "$2")], None);
        let root = owned_event_id!("$b");
        assert!(loaded.concerns(&root, None));
        assert!(!loaded.concerns(&owned_event_id!("$3"), None));
        assert!(loaded.concerns(&owned_event_id!("$3"), Some(&root)));

        loaded.hear(message("$3", 5), Some(&root));
        assert_eq!(shown(&loaded), [("$a", "$1", 2, 1), ("$b", "$3", 5, 2)]);
        // The page already had it, or its key came late.
        loaded.hear(message("$3", 6), Some(&root));
        loaded.hear(message("$b", 7), None);
        assert_eq!(shown(&loaded), [("$a", "$1", 2, 1), ("$b", "$3", 6, 2)]);
        assert_eq!(loaded.threads[1].root.sent_ms, 7);
    }
}
