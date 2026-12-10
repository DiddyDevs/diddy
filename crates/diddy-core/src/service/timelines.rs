//! Room timelines: building, caching, forwarding to the UI, receipts, typing.
//!
//! A child module of `service` so it can use `Core`'s private internals
//! without widening their visibility.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::StreamExt as _;
use matrix_sdk::room::Receipts;
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
use matrix_sdk::ruma::{OwnedRoomId, OwnedTransactionId, RoomId};
use matrix_sdk::{Room, RoomState};
use matrix_sdk_ui::timeline::{
    RoomExt as _, SendTarget, Timeline, TimelineEventItemId, TimelineFocus,
    TimelineReadReceiptTracking, default_event_filter,
};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tracing::debug;

use super::{Core, CoreEvent, CoreFuture};
use crate::timeline::{NameCache, TimelineUpdate, is_call_plumbing_event, is_unknown_message_type};

/// Built timelines kept alive after the UI leaves a room, so coming back is
/// instant and keeps the loaded history. Others are dropped.
const MAX_CACHED_TIMELINES: usize = 3;

/// Receipts are coalesced over this window; the latest event at the end wins.
const READ_RECEIPT_DEBOUNCE: Duration = Duration::from_millis(800);

/// Events requested per back-pagination.
pub const PAGINATION_BATCH: u16 = 30;

#[derive(Default)]
pub(super) struct Timelines {
    inner: Mutex<TimelineCache>,
}

#[derive(Default)]
struct TimelineCache {
    entries: HashMap<OwnedRoomId, Entry>,
    /// Monotonic counter for "least recently used".
    clock: u64,
}

struct Entry {
    timeline: Arc<Timeline>,
    last_used: u64,
    /// Forwarding tasks; non-empty while the UI has the room open.
    tasks: Vec<JoinHandle<()>>,
    read_pending: Arc<AtomicBool>,
}

impl Entry {
    fn close(&mut self) {
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

/// Which cached rooms to drop so that at most `max` remain. Open rooms are
/// never dropped; among the rest the least recently used go first.
fn eviction_order<K: Clone>(entries: &[(K, u64, bool)], max: usize) -> Vec<K> {
    let excess = entries.len().saturating_sub(max);
    let mut idle: Vec<_> = entries.iter().filter(|(_, _, open)| !open).collect();
    idle.sort_by_key(|(_, last_used, _)| *last_used);
    idle.into_iter()
        .take(excess)
        .map(|(key, _, _)| key.clone())
        .collect()
}

impl Timelines {
    fn lock(&self) -> MutexGuard<'_, TimelineCache> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, room_id: &RoomId) -> Option<Arc<Timeline>> {
        let mut cache = self.lock();
        cache.clock += 1;
        let clock = cache.clock;
        let entry = cache.entries.get_mut(room_id)?;
        entry.last_used = clock;
        Some(entry.timeline.clone())
    }

    /// Stores `timeline` unless another task was faster; returns the stored one.
    fn insert(&self, room_id: OwnedRoomId, timeline: Arc<Timeline>) -> Arc<Timeline> {
        let mut cache = self.lock();
        cache.clock += 1;
        let clock = cache.clock;
        let stored = cache
            .entries
            .entry(room_id)
            .or_insert_with(|| Entry {
                timeline,
                last_used: clock,
                tasks: Vec::new(),
                read_pending: Arc::default(),
            })
            .timeline
            .clone();
        let overview: Vec<_> = cache
            .entries
            .iter()
            .map(|(id, e)| (id.clone(), e.last_used, !e.tasks.is_empty()))
            .collect();
        for id in eviction_order(&overview, MAX_CACHED_TIMELINES) {
            // Never evict the one just built, even if the UI has not opened it yet.
            if cache
                .entries
                .get(&id)
                .is_some_and(|e| Arc::ptr_eq(&e.timeline, &stored))
            {
                continue;
            }
            cache.entries.remove(&id);
        }
        stored
    }

    /// Replaces the forwarding tasks of a room, aborting the old ones. Aborts
    /// the new ones if the room was evicted in the meantime.
    fn set_tasks(&self, room_id: &RoomId, tasks: Vec<JoinHandle<()>>) {
        let mut cache = self.lock();
        match cache.entries.get_mut(room_id) {
            Some(entry) => {
                entry.close();
                entry.tasks = tasks;
            }
            None => tasks.iter().for_each(JoinHandle::abort),
        }
    }

    fn read_state(&self, room_id: &RoomId) -> Option<(Arc<Timeline>, Arc<AtomicBool>)> {
        let cache = self.lock();
        let entry = cache.entries.get(room_id)?;
        Some((entry.timeline.clone(), entry.read_pending.clone()))
    }

    pub(super) fn clear(&self) {
        let mut cache = self.lock();
        for entry in cache.entries.values_mut() {
            entry.close();
        }
        cache.entries.clear();
    }
}

impl Core {
    /// Starts streaming the room's timeline as [`CoreEvent::Timeline`] (first a
    /// snapshot, then diffs) and its typing notices as [`CoreEvent::Typing`].
    pub fn open_room(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.open_room_inner(&room_id).await })
    }

    /// Stops the streams of [`Core::open_room`]. The timeline stays cached.
    pub fn close_room(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            core.inner.timelines.set_tasks(&room_id, Vec::new());
            if let Some(active) = core.inner.active.lock().await.as_ref() {
                active
                    .sync
                    .room_list_service()
                    .remove_room_subscriptions(&[&room_id]);
            }
            Ok(())
        })
    }

    /// Loads older events. Resolves to `true` once the start of the room is
    /// reached.
    pub fn paginate_backwards(&self, room_id: String, count: u16) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let (timeline, _) = core.timeline_for(&RoomId::parse(&room_id)?).await?;
            Ok(timeline.paginate_backwards(count).await?)
        })
    }

    /// Marks the room's main timeline as read up to its latest event (read
    /// receipt and fully-read marker). Threads stay unread until they are
    /// opened, see [`Core::mark_thread_read`]. Calls within a short window are
    /// coalesced, so the UI may call this on every new item while the user is
    /// looking at the end.
    pub fn mark_room_read(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            let Some((timeline, pending)) = core.inner.timelines.read_state(&room_id) else {
                return Ok(());
            };
            if pending.swap(true, Ordering::AcqRel) {
                return Ok(());
            }
            tokio::time::sleep(READ_RECEIPT_DEBOUNCE).await;
            let public = core.inner.public_receipts.load(Ordering::Relaxed);
            let result = send_read_receipts(&timeline, public).await;
            pending.store(false, Ordering::Release);
            result
        })
    }

    /// Tells the room whether the user is typing. The SDK suppresses repeated
    /// requests, so calling this on every keystroke is cheap on the network.
    pub fn set_typing(&self, room_id: String, typing: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            if typing && !core.inner.send_typing.load(Ordering::Relaxed) {
                return Ok(());
            }
            let (_, room) = core.timeline_for(&RoomId::parse(&room_id)?).await?;
            room.typing_notice(typing).await?;
            Ok(())
        })
    }

    /// Sends a failed local echo again. Set `thread_root` if it is in the open
    /// thread.
    pub fn retry_send(
        &self,
        room_id: String,
        thread_root: Option<String>,
        transaction_id: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let id = TimelineEventItemId::TransactionId(OwnedTransactionId::from(transaction_id));
            timeline.retry_send(&id, SendTarget::Event).await?;
            Ok(())
        })
    }

    /// Discards a local echo that was not sent. Set `thread_root` if it is in
    /// the open thread.
    pub fn abort_send(
        &self,
        room_id: String,
        thread_root: Option<String>,
        transaction_id: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let id = TimelineEventItemId::TransactionId(OwnedTransactionId::from(transaction_id));
            timeline.abort_send(&id, SendTarget::Event).await?;
            Ok(())
        })
    }

    /// Sends through the timeline so the message shows up as a local echo.
    pub(super) async fn send_markdown(&self, room_id: &str, body: String) -> Result<()> {
        self.send_content(
            &RoomId::parse(room_id)?,
            matrix_sdk::ruma::events::room::message::RoomMessageEventContent::text_markdown(body),
        )
        .await
    }

    pub(crate) async fn send_content(
        &self,
        room_id: &RoomId,
        content: matrix_sdk::ruma::events::room::message::RoomMessageEventContent,
    ) -> Result<()> {
        let (timeline, _) = self.timeline_for(room_id).await?;
        timeline.send(content.into()).await?;
        Ok(())
    }

    pub(crate) async fn timeline_for(&self, room_id: &RoomId) -> Result<(Arc<Timeline>, Room)> {
        let client = self.client().await?;
        let room = client.get_room(room_id).context("unknown room")?;
        if room.state() != RoomState::Joined {
            anyhow::bail!("room is not joined");
        }
        if let Some(timeline) = self.inner.timelines.get(room_id) {
            return Ok((timeline, room));
        }
        let timeline = room
            .timeline_builder()
            // Replies in a thread live in the thread panel; the room shows the
            // root with a summary.
            .with_focus(TimelineFocus::Live {
                hide_threaded_events: true,
            })
            // Keeps the SDK's default filter and drops call slot and membership
            // events, which would otherwise show as "updated the room settings".
            // Messages of unknown types stay, to show as unsupported.
            .event_filter(|event, rules| {
                (default_event_filter(event, rules) || is_unknown_message_type(event))
                    && !is_call_plumbing_event(&event.event_type().to_string())
            })
            .track_read_marker_and_receipts(TimelineReadReceiptTracking::AllEvents)
            .build()
            .await?;
        let timeline = self
            .inner
            .timelines
            .insert(room_id.to_owned(), Arc::new(timeline));
        Ok((timeline, room))
    }

    async fn open_room_inner(&self, room_id: &str) -> Result<()> {
        let room_id = RoomId::parse(room_id)?;
        let (timeline, room) = self.timeline_for(&room_id).await?;
        if let Some(active) = self.inner.active.lock().await.as_ref() {
            // Makes sliding sync deliver this room's events even if it is far
            // down the room list.
            active
                .sync
                .room_list_service()
                .set_room_subscriptions(&[&room_id])
                .await;
        }
        let tasks = vec![
            self.watch_threads(room.clone(), timeline.clone()),
            self.spawn(
                self.clone()
                    .forward_timeline(room_id.clone(), timeline, room.clone()),
            ),
            self.spawn(self.clone().forward_typing(room_id.clone(), room)),
        ];
        self.inner.timelines.set_tasks(&room_id, tasks);
        Ok(())
    }

    async fn forward_timeline(self, room_id: OwnedRoomId, timeline: Arc<Timeline>, room: Room) {
        let (items, stream) = timeline.subscribe().await;
        let mut names = NameCache::new(room);
        let snapshot = names.map_items(items.iter()).await;
        self.fetch_reply_details(&timeline, &mut names);
        let room = room_id.to_string();
        self.emit(CoreEvent::Timeline {
            room_id: room.clone(),
            update: TimelineUpdate::Snapshot(snapshot),
        });
        let mut stream = Box::pin(stream);
        while let Some(diffs) = stream.next().await {
            let diffs = names.map_diffs(diffs).await;
            self.fetch_reply_details(&timeline, &mut names);
            self.emit(CoreEvent::Timeline {
                room_id: room.clone(),
                update: TimelineUpdate::Diffs(diffs),
            });
        }
        debug!(%room, "timeline stream ended");
    }

    async fn forward_typing(self, room_id: OwnedRoomId, room: Room) {
        // Dropping the guard unregisters the handler, which happens when this
        // task is aborted by `close_room`.
        let (_guard, mut typing) = room.subscribe_to_typing_notifications();
        let mut names = NameCache::new(room);
        loop {
            match typing.recv().await {
                Ok(user_ids) => {
                    let mut users = Vec::with_capacity(user_ids.len());
                    for user_id in &user_ids {
                        users.push(names.resolve(user_id).await);
                    }
                    self.emit(CoreEvent::Typing {
                        room_id: room_id.to_string(),
                        users,
                    });
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    }
}

/// Read receipt and fully-read marker on the latest event. The SDK skips
/// receipts that would not move forward.
///
/// The timeline hides threaded events, so its receipt is for `thread_id:
/// "main"` (MSC3771). An unthreaded one, as `/read_markers` sends, would mark
/// the replies in every thread as read along with it.
async fn send_read_receipts(timeline: &Timeline, public: bool) -> Result<()> {
    let kind = if public {
        ReceiptType::Read
    } else {
        ReceiptType::ReadPrivate
    };
    // Without any event this only clears the manual "unread" flag.
    timeline.mark_as_read(kind).await?;
    if let Some(event_id) = timeline.latest_event_id().await {
        let marker = Receipts::new().fully_read_marker(event_id);
        timeline.send_multiple_receipts(marker).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_drops_least_recently_used_idle_rooms() {
        let entries = [
            ("a", 1, false),
            ("b", 5, false),
            ("c", 3, false),
            ("d", 4, false),
        ];
        assert_eq!(eviction_order(&entries, 3), ["a"]);
        assert_eq!(eviction_order(&entries, 2), ["a", "c"]);
        assert!(eviction_order(&entries, 4).is_empty());
    }

    #[test]
    fn eviction_never_drops_open_rooms() {
        let entries = [("a", 1, true), ("b", 2, true), ("c", 3, false)];
        assert_eq!(eviction_order(&entries, 1), ["c"]);
        assert_eq!(eviction_order(&entries, 0), ["c"]);
    }
}
