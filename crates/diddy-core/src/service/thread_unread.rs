//! Watches the threads of an open room and reports them as
//! [`CoreEvent::RoomThreads`]: which have unread replies, and the list behind
//! the "Threads" button.
//!
//! Threads are found in three places: roots in the room's timeline, replies
//! arriving with sync and the server's thread list (`/threads`, see
//! [`ThreadList`]). How far each one is read comes from the SDK's
//! event cache and our receipts; the rules are in [`crate::threads`].
//!
//! The room's badge (see `room_state::select_counts`) is not made of these
//! counts and they are not added to it. The SDK counts thread replies on the
//! badge and does not drop them for the receipts threads are read with, so the
//! watcher sends one more receipt once every thread is read, see
//! [`Watch::clear_badge`]. The SDK's count starts at the newest read message of
//! the main timeline, so there a reply older than that one no longer shows on
//! the badge, only on its thread. In rooms in the clear the badge also takes
//! the server's counts, which tuwunel does not send again after a thread's
//! receipt; the watcher marks them as out of date then (see
//! `room_state::stale_after_reading`).

use diddy_i18n::t;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::tasks::spawn;
use crate::tasks::task::JoinHandle;
use crate::tasks::time::Instant;
use futures_util::StreamExt as _;
#[cfg(not(target_family = "wasm"))]
use futures_util::future::BoxFuture;
#[cfg(target_family = "wasm")]
use futures_util::future::LocalBoxFuture as BoxFuture;
use futures_util::stream::{BoxStream, SelectAll};
use matrix_sdk::Room;
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::event_cache::{RoomEventCache, RoomEventCacheUpdate, ThreadEventCache};
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType as SendReceiptType;
use matrix_sdk::ruma::events::AnySyncTimelineEvent;
use matrix_sdk::ruma::events::receipt::{ReceiptThread, ReceiptType};
use matrix_sdk::ruma::events::relation::RelationType;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};
use matrix_sdk::serde_helpers::extract_thread_root;
use matrix_sdk::sync::RoomUpdate;
use matrix_sdk_base::serde_helpers::extract_relation;
use matrix_sdk_ui::eyeball_im::VectorDiff;
use matrix_sdk_ui::timeline::{Timeline, TimelineItem, TimelineItemContent};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, mpsc};
use tracing::warn;

use super::{Core, CoreEvent, CoreFuture};
use crate::message_actions::{ThreadReply, content_snippet};
use crate::retention::is_expired;
use crate::room_state;
use crate::threads::{
    BadgeEvent, ReplyCounts, ReplyInfo, RoomThreads, ThreadListEntry, ThreadListState,
    ThreadReadState, ThreadUnread, catch_up_target, count_replies_after, sort_threads,
    thread_unread,
};
use crate::timeline::{NameCache, distinct_users};
use crate::trust;
use list::{Message, Thread, ThreadList};
use reads::{News, ReadUpTo, StoreReads};

mod list;
mod reads;

/// How often the list of a room with a retention time is looked over.
const EXPIRY_CHECK: Duration = Duration::from_secs(60);

/// Changes are collected this long before the state is computed again; one
/// sync touches several of the sources at once.
const SETTLE: Duration = Duration::from_millis(150);
/// Keep recent rooms' thread lists warm across room switches so hopping back
/// and forth does not re-issue `GET /threads` every time.
const THREAD_LIST_CACHE_LIMIT: usize = 10;
const THREAD_LIST_TTL: Duration = Duration::from_secs(5 * 60);

struct CachedThreadList {
    list: Arc<ThreadList>,
    loaded_at: Option<web_time::Instant>,
    last_used: web_time::Instant,
}

/// The way to the watchers of the open rooms. One entry per room, so that a
/// room that finishes opening late does not take another one's place.
#[derive(Default)]
pub(super) struct ThreadWatch {
    senders: Mutex<HashMap<OwnedRoomId, mpsc::UnboundedSender<Command>>>,
    lists: Mutex<HashMap<OwnedRoomId, CachedThreadList>>,
}

enum Command {
    LoadMore,
    /// We just sent a receipt for this thread; do not wait for sync to echo
    /// it before dropping the marker.
    MarkedRead(OwnedEventId, u64),
    /// Older replies were loaded in an open thread. They are stored, and the
    /// room's events say nothing of them.
    Paginated,
}

impl ThreadWatch {
    fn lock(&self) -> MutexGuard<'_, HashMap<OwnedRoomId, mpsc::UnboundedSender<Command>>> {
        self.senders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lists(&self) -> MutexGuard<'_, HashMap<OwnedRoomId, CachedThreadList>> {
        self.lists.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start(
        &self,
        room_id: OwnedRoomId,
    ) -> (
        mpsc::UnboundedSender<Command>,
        mpsc::UnboundedReceiver<Command>,
    ) {
        let (sender, receiver) = mpsc::unbounded_channel();
        self.lock().insert(room_id, sender.clone());
        (sender, receiver)
    }

    fn stop(&self, room_id: &RoomId, sender: &mpsc::UnboundedSender<Command>) {
        let mut senders = self.lock();
        if senders
            .get(room_id)
            .is_some_and(|current| current.same_channel(sender))
        {
            senders.remove(room_id);
        }
    }

    /// Returns a cached [`ThreadList`] for `room` along with whether its first
    /// page is still fresh.
    fn get_or_create_list(&self, room: &Room) -> (Arc<ThreadList>, bool) {
        let now = web_time::Instant::now();
        let mut lists = self.lists();
        if let Some(entry) = lists.get_mut(room.room_id()) {
            entry.last_used = now;
            let fresh = entry
                .loaded_at
                .is_some_and(|at| now.saturating_duration_since(at) < THREAD_LIST_TTL);
            return (entry.list.clone(), fresh);
        }
        if lists.len() >= THREAD_LIST_CACHE_LIMIT
            && let Some(oldest) = lists
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(id, _)| id.clone())
        {
            lists.remove(&oldest);
        }
        let list = Arc::new(ThreadList::new(room.clone()));
        lists.insert(
            room.room_id().to_owned(),
            CachedThreadList {
                list: list.clone(),
                loaded_at: None,
                last_used: now,
            },
        );
        (list, false)
    }

    fn mark_loaded(&self, room_id: &RoomId) {
        let now = web_time::Instant::now();
        if let Some(entry) = self.lists().get_mut(room_id) {
            entry.loaded_at = Some(now);
            entry.last_used = now;
        }
    }

    /// Drops the cached thread list for `room_id` when sync brings a thread
    /// reply or a gap while the room is closed.
    pub(super) fn invalidate_room(&self, room_id: &RoomId) {
        self.lists().remove(room_id);
    }

    /// Drops all cached thread lists (e.g. after a lagged sync stream, or when
    /// nobody looks at Diddy).
    pub(super) fn invalidate_lists(&self) {
        self.lists().clear();
    }

    /// Does nothing if the room is not watched.
    fn send(&self, room_id: &RoomId, command: Command) {
        if let Some(sender) = self.lock().get(room_id) {
            // Fails only if the room was closed, and then nobody is looking.
            let _ = sender.send(command);
        }
    }

    /// Ends the watchers and clears cached thread lists.
    pub(super) fn clear(&self) {
        self.lock().clear();
        self.lists().clear();
    }
}

/// Whether any timeline event in a sync batch belongs to a thread.
pub(super) fn brings_thread_reply(events: &[TimelineEvent]) -> bool {
    events
        .iter()
        .any(|event| extract_thread_root(event.raw()).is_some())
}

impl Core {
    /// Loads the next page of the open room's thread list, or tries again
    /// after it failed.
    pub fn load_more_threads(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.inner
                .thread_watch
                .send(&RoomId::parse(&room_id)?, Command::LoadMore);
            Ok(())
        })
    }

    /// Starts the watcher of a room that is being opened.
    pub(super) fn watch_threads(&self, room: Room, timeline: Arc<Timeline>) -> JoinHandle<()> {
        let (sender, commands) = self.inner.thread_watch.start(room.room_id().to_owned());
        self.spawn(
            self.clone()
                .run_thread_watch(room, timeline, sender, commands),
        )
    }

    pub(super) fn thread_marked_read(&self, room_id: &str, root_event_id: &str, timestamp_ms: u64) {
        let (Ok(room_id), Ok(root)) = (RoomId::parse(room_id), EventId::parse(root_event_id))
        else {
            return;
        };
        self.inner
            .thread_watch
            .send(&room_id, Command::MarkedRead(root, timestamp_ms));
    }

    pub(super) fn thread_paginated(&self, room_id: &str) {
        if let Ok(room_id) = RoomId::parse(room_id) {
            self.inner.thread_watch.send(&room_id, Command::Paginated);
        }
    }

    async fn run_thread_watch(
        self,
        room: Room,
        timeline: Arc<Timeline>,
        sender: mpsc::UnboundedSender<Command>,
        mut commands: mpsc::UnboundedReceiver<Command>,
    ) {
        // Remove the command sender when the room is closed or aborted.
        struct SenderGuard {
            core: Core,
            room_id: OwnedRoomId,
            sender: mpsc::UnboundedSender<Command>,
        }
        impl Drop for SenderGuard {
            fn drop(&mut self) {
                self.core
                    .inner
                    .thread_watch
                    .stop(&self.room_id, &self.sender);
            }
        }
        let _sender_guard = SenderGuard {
            core: self.clone(),
            room_id: room.room_id().to_owned(),
            sender,
        };
        let client = room.client();
        // Subscribed first, so nothing is missed while the rest is set up.
        let mut sync = client.subscribe_to_room_updates(room.room_id());
        // The SDK's counts change after the room update went out.
        let mut infos = client.room_info_notable_update_receiver();
        let Some(mut watch) = Watch::new(room).await else {
            return;
        };
        let (list, list_fresh) = self.inner.thread_watch.get_or_create_list(&watch.room);
        // The same for how the messages of the list are encrypted.
        let mut trust_changes = std::pin::pin!(trust::refresh::changes(&client).await);
        let (events, mut event_changes) = match watch.room_cache.subscribe().await {
            Ok(subscription) => subscription,
            Err(err) => {
                warn!("watching the threads failed: {err:#}");
                return;
            }
        };
        // Some may have been decrypted or deleted since the list was open.
        list.hear(events, false).await;

        let (items, timeline_changes) = timeline.subscribe().await;
        let mut timeline_changes = Box::pin(timeline_changes);
        for root in items.iter().filter_map(|item| thread_root_of(item)) {
            watch.track(&root).await;
        }

        // The first page, so the "Threads" button knows about unread threads
        // whose root is not loaded in the timeline. Skip re-fetching when the
        // room's list was already loaded recently and no thread reply arrived.
        let mut loading = (!list_fresh).then(|| load_page(list.clone(), true));
        let mut error = None;
        // Threads that got a reply; the list may not have them yet.
        let mut replied = BTreeSet::new();
        let mut shown = RoomThreads::default();
        let mut sent = false;
        // A thread was read here, and the room's badge may still have to
        // follow; see `room_state::stale_after_reading`.
        let mut read_thread = false;
        // The list shows what is known; it is drawn again when the server knows better.
        let mut retention = self.watch_retention(watch.room.clone()).await;
        let mut update_at = Some(Instant::now() + SETTLE);
        // Messages of this room expire, also while nothing happens in it.
        let mut expiring = false;

        loop {
            tokio::select! {
                update = event_changes.recv() => match update {
                    Ok(RoomEventCacheUpdate::UpdateTimelineEvents(update)) => {
                        let forgotten = watch.hear(&News::of_diffs(&update));
                        if !list.update(update).await && !forgotten {
                            continue;
                        }
                    }
                    // Also comes when replies were decrypted late.
                    Ok(RoomEventCacheUpdate::UpdateThreadSummary { thread_root, .. }) => {
                        if !watch.hear(&[News::of_thread(thread_root)]) {
                            continue;
                        }
                    }
                    Ok(_) => continue,
                    Err(RecvError::Lagged(_)) => {
                        watch.hear(&[News::Everything]);
                    }
                    Err(RecvError::Closed) => break,
                },
                Some(changed) = trust_changes.next() => {
                    if watch.names.changed_marks(&changed).await.is_empty() {
                        continue;
                    }
                }
                Some(diffs) = timeline_changes.next() => {
                    for root in diffs.iter().flat_map(new_items).filter_map(|i| thread_root_of(i)) {
                        watch.track(&root).await;
                    }
                }
                update = sync.recv() => match update {
                    Ok(RoomUpdate::Joined { updates, .. }) => {
                        watch.hear(&News::of_sync(&updates, watch.room.own_user_id()));
                        for event in &updates.timeline.events {
                            let Some(root) = extract_thread_root(event.raw()) else {
                                continue;
                            };
                            if let Some(reply) = watch.reply_info(event) {
                                watch.saw_reply(&root, reply).await;
                            }
                            replied.insert(root);
                        }
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {
                        watch.hear(&[News::Everything]);
                    }
                    Err(RecvError::Closed) => break,
                },
                info = infos.recv() => match info {
                    Ok(info)
                        if &*info.room_id != watch.room.room_id()
                            || !room_state::counts_may_have_changed(info.reasons) =>
                    {
                        continue;
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
                () = watch.counts_changed.notified() => {}
                Ok(()) = retention.changed() => {}
                command = commands.recv() => match command {
                    Some(Command::LoadMore) => {
                        if loading.is_none() {
                            error = None;
                            loading = Some(load_page(list.clone(), false));
                        }
                    }
                    Some(Command::MarkedRead(root, timestamp_ms)) => {
                        watch.hear(&[News::Receipt(Some(root.clone()))]);
                        if let Some(thread) = watch.track(&root).await {
                            thread.marked_ms = marked_through(thread.marked_ms, timestamp_ms);
                        }
                        read_thread = true;
                    }
                    Some(Command::Paginated) => {
                        watch.hear(&[News::Everything]);
                    }
                    None => break,
                },
                result = async {
                    match loading.as_mut() {
                        Some(load) => load.await,
                        None => std::future::pending().await,
                    }
                } => {
                    loading = None;
                    if result.is_ok() {
                        self.inner.thread_watch.mark_loaded(watch.room.room_id());
                    }
                    error = result.err();
                }
                () = crate::tasks::time::sleep(EXPIRY_CHECK), if expiring => {}
                () = crate::tasks::time::sleep_until(update_at.unwrap_or_else(Instant::now)),
                    if update_at.is_some() =>
                {
                    update_at = None;
                    if loading.is_none() && error.is_none() && !replied.is_empty() {
                        for thread in list.threads() {
                            replied.remove(&thread.root.event_id);
                        }
                        // A thread is missing. Starting over puts it on the
                        // first page.
                        if !std::mem::take(&mut replied).is_empty() {
                            loading = Some(load_page(list.clone(), true));
                        }
                    }
                    let cutoff = self.retention_cutoff(&watch.room).await;
                    expiring = cutoff.is_some();
                    let threads = watch
                        .snapshot(&list, loading.is_some(), error.as_deref(), cutoff)
                        .await;
                    // While the list is loading, unread threads may be missing.
                    if loading.is_none() && threads.unread.is_empty() {
                        let kind = if self.inner.public_receipts.load(Ordering::Relaxed) {
                            SendReceiptType::Read
                        } else {
                            SendReceiptType::ReadPrivate
                        };
                        watch.clear_badge(kind).await;
                        if read_thread && watch.read_entirely() {
                            read_thread = false;
                            if watch.mark_stale_server_counts(&self.inner.stale_counts) {
                                self.emit_room_state(&client).await;
                            }
                        }
                    }
                    if !sent || threads != shown {
                        sent = true;
                        shown = threads.clone();
                        self.emit(CoreEvent::RoomThreads {
                            room_id: watch.room.room_id().to_string(),
                            threads,
                        });
                    }
                    continue;
                }
            }
            update_at.get_or_insert_with(|| Instant::now() + SETTLE);
        }
    }
}

fn load_page(list: Arc<ThreadList>, from_start: bool) -> BoxFuture<'static, Result<(), String>> {
    Box::pin(async move {
        list.load(from_start).await.map_err(|err| {
            warn!("loading the thread list failed: {err:#}");
            err.to_string()
        })
    })
}

/// The items a diff adds or replaces.
fn new_items(diff: &VectorDiff<Arc<TimelineItem>>) -> Vec<&Arc<TimelineItem>> {
    match diff {
        VectorDiff::Append { values } | VectorDiff::Reset { values } => values.iter().collect(),
        VectorDiff::PushBack { value }
        | VectorDiff::PushFront { value }
        | VectorDiff::Insert { value, .. }
        | VectorDiff::Set { value, .. } => vec![value],
        VectorDiff::Clear
        | VectorDiff::PopBack
        | VectorDiff::PopFront
        | VectorDiff::Remove { .. }
        | VectorDiff::Truncate { .. } => Vec::new(),
    }
}

/// The thread an item belongs to: the one it started, or the one it replies
/// in (the room shows thread replies too, and their root may not be loaded).
fn thread_root_of(item: &TimelineItem) -> Option<OwnedEventId> {
    let event = item.as_event()?;
    match event.content() {
        TimelineItemContent::MsgLike(msg) if msg.thread_summary.is_some() => {
            event.event_id().map(ToOwned::to_owned)
        }
        TimelineItemContent::MsgLike(msg) => msg.thread_root.clone(),
        _ => None,
    }
}

fn is_redacted(raw: &Raw<AnySyncTimelineEvent>) -> bool {
    raw.get_field::<serde_json::Value>("unsigned")
        .ok()
        .flatten()
        .is_some_and(|unsigned| unsigned.get("redacted_because").is_some())
}

/// A new message or a notification; edits and redacted messages are neither.
fn counts_towards_badge(event: &TimelineEvent) -> bool {
    let raw = event.raw();
    if is_redacted(raw) || matches!(extract_relation(raw), Some((RelationType::Replacement, _))) {
        return false;
    }
    let is_message = raw
        .get_field::<String>("type")
        .ok()
        .flatten()
        .is_some_and(|kind| {
            matches!(
                kind.as_str(),
                "m.room.message"
                    | "m.room.encrypted"
                    | "m.sticker"
                    | "m.poll.start"
                    | "m.poll.end"
                    | "org.matrix.msc3381.poll.start"
                    | "org.matrix.msc3381.poll.end"
            )
        });
    is_message
        || event.push_actions().is_some_and(|actions| {
            actions
                .iter()
                .any(|action| action.should_notify() || action.is_highlight())
        })
}

fn newer(a: Option<ReplyInfo>, b: ReplyInfo) -> ReplyInfo {
    match a {
        Some(a) if a.timestamp_ms > b.timestamp_ms => a,
        _ => b,
    }
}

// Receipts may complete out of order, after more replies have arrived.
fn marked_through(previous: Option<u64>, displayed_ms: u64) -> Option<u64> {
    previous.max(Some(displayed_ms))
}

struct Tracked {
    cache: ThreadEventCache,
    /// The newest reply seen in sync or the thread list.
    latest: Option<ReplyInfo>,
    /// Read up to here by a receipt sync has not echoed yet.
    marked_ms: Option<u64>,
}

/// Notifies `changed` whenever one of the streams in `new` has something.
///
/// Has to run in a task of its own. The SDK wakes a listener to a thread's
/// counts by handing it a read lock on them, and that lock is held until the
/// listener is polled. A watcher that listened itself, and then asked the event
/// cache for something, kept that lock while it waited for a sync that waited
/// for the lock: nothing was sent or shown in any thread again.
async fn follow_counts(
    mut new: mpsc::UnboundedReceiver<BoxStream<'static, ()>>,
    changed: Arc<Notify>,
) {
    let mut counts = SelectAll::new();
    loop {
        tokio::select! {
            thread = new.recv() => match thread {
                Some(thread) => counts.push(thread),
                None => return,
            },
            Some(()) = counts.next() => changed.notify_one(),
        }
    }
}

struct Watch {
    room: Room,
    room_cache: RoomEventCache,
    /// Keeps the event cache's tasks alive.
    _drop_handles: Arc<matrix_sdk::event_cache::EventCacheDropHandles>,
    threads: BTreeMap<OwnedEventId, Tracked>,
    /// The changes of the SDK's counts of each tracked thread, for
    /// [`follow_counts`].
    counts: mpsc::UnboundedSender<BoxStream<'static, ()>>,
    counts_changed: Arc<Notify>,
    names: NameCache,
    /// What was read of the receipts and replies. Never locked for longer
    /// than it takes to look.
    reads: Mutex<StoreReads>,
    /// The reply the last receipt of [`Watch::clear_badge`] went to, so it is
    /// not sent again while sync has not echoed it.
    caught_up: Option<OwnedEventId>,
}

impl Watch {
    async fn new(room: Room) -> Option<Self> {
        let client = room.client();
        let (room_cache, drop_handles) = match client.event_cache()?.room(room.room_id()).await {
            Ok(cache) => cache,
            Err(err) => {
                warn!("watching the threads failed: {err:#}");
                return None;
            }
        };
        let (counts, new) = mpsc::unbounded_channel();
        let counts_changed = Arc::new(Notify::new());
        // Ends when the watch, and `counts` with it, is dropped.
        spawn(follow_counts(new, counts_changed.clone()));
        Some(Self {
            names: NameCache::new(room.clone()),
            room,
            room_cache,
            _drop_handles: drop_handles,
            threads: BTreeMap::new(),
            counts,
            counts_changed,
            reads: Mutex::default(),
            caught_up: None,
        })
    }

    fn reads(&self) -> MutexGuard<'_, StoreReads> {
        self.reads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has the stores asked again for what may be different now. Returns
    /// whether that is anything known so far.
    fn hear(&self, news: &[News]) -> bool {
        let mut reads = self.reads();
        let mut forgotten = false;
        for news in news {
            forgotten |= reads.hear(news);
        }
        forgotten
    }

    async fn track(&mut self, root: &EventId) -> Option<&mut Tracked> {
        if !self.threads.contains_key(root) {
            let client = self.room.client();
            let thread = client.event_cache()?.thread(self.room.room_id(), root);
            let cache = match thread.await {
                Ok((cache, _)) => cache,
                Err(err) => {
                    warn!(%root, "watching a thread failed: {err:#}");
                    return None;
                }
            };
            match cache.subscribe_to_thread_info().await {
                Ok(info) => {
                    // Fails only if the task that listens is gone, with the app.
                    let _ = self.counts.send(info.map(|_| ()).boxed());
                }
                Err(err) => warn!(%root, "watching a thread failed: {err:#}"),
            }
            self.threads.insert(
                root.to_owned(),
                Tracked {
                    cache,
                    latest: None,
                    marked_ms: None,
                },
            );
        }
        self.threads.get_mut(root)
    }

    async fn saw_reply(&mut self, root: &EventId, reply: ReplyInfo) {
        if let Some(thread) = self.track(root).await {
            thread.latest = Some(newer(thread.latest, reply));
        }
    }

    fn reply_info(&self, event: &TimelineEvent) -> Option<ReplyInfo> {
        Some(ReplyInfo {
            timestamp_ms: event.timestamp()?.0.into(),
            is_own: event.sender()? == self.room.own_user_id(),
            is_mention: event
                .push_actions()
                .is_some_and(|actions| actions.iter().any(|action| action.is_highlight())),
        })
    }

    /// The replies of a thread that are in the local store.
    async fn stored_replies(&self, root: &EventId) -> Arc<[ReplyInfo]> {
        let known = self.reads().replies(root);
        if let Some(replies) = known {
            return replies;
        }
        let relations = self
            .room_cache
            .find_event_relations(root, Some(vec![RelationType::Thread]))
            .await;
        match relations {
            Ok(events) => {
                let replies: Arc<[_]> = events.iter().filter_map(|e| self.reply_info(e)).collect();
                self.reads().keep_replies(root.to_owned(), replies.clone());
                replies
            }
            Err(err) => {
                warn!(%root, "reading a thread failed: {err:#}");
                Arc::default()
            }
        }
    }

    /// Time of the newest event our receipts for the thread `root` cover, or
    /// our unthreaded ones.
    async fn receipt_time(&self, root: Option<&EventId>) -> Option<u64> {
        let root = root.map(ToOwned::to_owned);
        let known = self.reads().receipt(&root).map(ReadUpTo::ms);
        if let Some(time) = known {
            return time;
        }
        let thread = &root
            .clone()
            .map_or(ReceiptThread::Unthreaded, ReceiptThread::Thread);
        let own = self.room.own_user_id();
        let (public, private) = tokio::join!(
            self.room.load_user_receipt(ReceiptType::Read, thread, own),
            self.room
                .load_user_receipt(ReceiptType::ReadPrivate, thread, own),
        );
        let mut read = ReadUpTo::default();
        let mut failed = false;
        for loaded in [public, private] {
            let (event_id, receipt) = match loaded {
                Ok(Some(receipt)) => receipt,
                Ok(None) => continue,
                Err(_) => {
                    failed = true;
                    continue;
                }
            };
            let event = self.room_cache.find_event(&event_id).await;
            failed |= event.is_err();
            let event_time = event.ok().flatten().and_then(|event| event.timestamp());
            let [event_ms, sent_ms] =
                [event_time, receipt.ts].map(|time| time.map(|time| u64::from(time.0)));
            read.add(event_id, event_ms, sent_ms);
        }
        let time = read.ms();
        if !failed {
            self.reads().keep_receipt(root, read);
        }
        time
    }

    /// Events our unthreaded and main-timeline receipts point at.
    async fn room_receipt_targets(&self) -> HashSet<OwnedEventId> {
        let own = self.room.own_user_id();
        let (u_pub, u_priv, m_pub, m_priv) = tokio::join!(
            self.room
                .load_user_receipt(ReceiptType::Read, &ReceiptThread::Unthreaded, own),
            self.room
                .load_user_receipt(ReceiptType::ReadPrivate, &ReceiptThread::Unthreaded, own),
            self.room
                .load_user_receipt(ReceiptType::Read, &ReceiptThread::Main, own),
            self.room
                .load_user_receipt(ReceiptType::ReadPrivate, &ReceiptThread::Main, own),
        );
        let mut targets = HashSet::new();
        for loaded in [u_pub, u_priv, m_pub, m_priv] {
            if let Ok(Some((event_id, _))) = loaded {
                targets.insert(event_id);
            }
        }
        targets
    }

    /// The SDK's count, which makes the badge of an encrypted room and part
    /// of the badge of a room in the clear, has thread replies too, and the
    /// receipts threads are read with do not move it. Once the whole room is
    /// read, an unthreaded receipt on the newest counted reply clears it.
    ///
    /// Only receipts that came back from sync count here: something that is
    /// merely assumed to be read must not end up marked as read.
    async fn clear_badge(&mut self, kind: SendReceiptType) {
        // Without a tracked thread there is no reply to clear the badge of.
        if self.threads.is_empty() || self.read_entirely() {
            return;
        }
        let targets = self.room_receipt_targets().await;
        let own = self.room.own_user_id();
        // Newest first: what `catch_up_target` needs, with the id of each event
        // and, for a reply, its thread and time.
        let mut seen = Vec::new();
        // Looks at the loaded events where they are: a copy of all of them is
        // large.
        let walked = self
            .room_cache
            .rfind_map_event_in_memory_by(|event| {
                let root = extract_thread_root(event.raw());
                let event_id = event.event_id();
                let badge_event = BadgeEvent {
                    is_receipt_target: event_id.is_some_and(|id| targets.contains(id)),
                    is_own: event.sender().as_deref() == Some(own),
                    counts: counts_towards_badge(event),
                    // Unread until the thread's receipt says otherwise.
                    reply_read: root.as_ref().map(|_| false),
                };
                if badge_event.counts || badge_event.is_read_position() {
                    let time = event.timestamp().map(|time| u64::from(time.0));
                    let reply = root.map(|root| (root, time));
                    seen.push((badge_event, event_id.map(ToOwned::to_owned), reply));
                }
                badge_event.ends_catch_up().then_some(())
            })
            .await;
        if let Err(err) = walked {
            warn!("reading the room's events failed: {err:#}");
            return;
        }
        // Something in the main timeline is unread, or the read position is not
        // loaded: no receipt of a thread can change that.
        if !seen
            .last()
            .is_some_and(|(event, ..)| event.is_read_position())
        {
            return;
        }
        let mut read_up_to = HashMap::new();
        for (badge_event, _, reply) in &mut seen {
            if badge_event.is_read_position() {
                continue;
            }
            let Some((root, time)) = reply.as_ref() else {
                continue;
            };
            if !read_up_to.contains_key(root) {
                let receipt = self.receipt_time(Some(root)).await;
                read_up_to.insert(root.clone(), receipt);
            }
            if time.is_none() || read_up_to[root] < *time {
                return;
            }
            badge_event.reply_read = Some(true);
        }
        let position = catch_up_target(seen.iter().map(|(event, ..)| *event));
        let Some(target) = position.and_then(|position| seen[position].1.clone()) else {
            return;
        };
        if self.caught_up.as_ref() == Some(&target) {
            return;
        }
        let sent = self
            .room
            .send_single_receipt(kind, ReceiptThread::Unthreaded, target.clone())
            .await;
        match sent {
            Ok(()) => self.caught_up = Some(target),
            Err(err) => warn!("marking the room as read failed: {err:#}"),
        }
    }

    /// The SDK counts nothing unread in the room.
    fn read_entirely(&self) -> bool {
        self.room.num_unread_notifications() == 0 && self.room.num_unread_mentions() == 0
    }

    /// In a room in the clear that has been read entirely, the server's
    /// counts that still say otherwise are out of date. Returns whether it
    /// marked any.
    fn mark_stale_server_counts(&self, stale: &room_state::StaleServerCounts) -> bool {
        if self.room.encryption_state().is_encrypted() {
            return false;
        }
        let server = room_state::server_counts(&self.room);
        let client = room_state::client_counts(&self.room);
        let Some(counts) = room_state::stale_after_reading(server, client) else {
            return false;
        };
        stale.mark(self.room.room_id(), counts);
        true
    }

    async fn unread_of(
        &self,
        root: &EventId,
        thread: &Tracked,
        unthreaded_ms: Option<u64>,
    ) -> Option<ThreadUnread> {
        let receipts = thread.cache.read_receipts().await.ok()?;
        let counted = ReplyCounts {
            messages: receipts.num_unread,
            mentions: receipts.num_mentions,
        };
        let own_thread = self.receipt_time(Some(root)).await;
        let read_up_to_ms = own_thread.max(unthreaded_ms).max(thread.marked_ms);
        let mut latest = thread.latest;
        let mut after_read = None;
        if counted.messages > 0 {
            let replies = self.stored_replies(root).await;
            for reply in replies.iter() {
                latest = Some(newer(latest, *reply));
            }
            // Without any receipt of ours everything is after the read
            // position; the SDK also counts the root message then, which is
            // not a reply.
            if !replies.is_empty() {
                let replies = replies.iter().copied();
                after_read = Some(count_replies_after(replies, read_up_to_ms.unwrap_or(0)));
            }
        }
        thread_unread(ThreadReadState {
            counted,
            latest,
            read_up_to_ms,
            after_read,
        })
    }

    async fn snapshot(
        &mut self,
        list: &ThreadList,
        loading: bool,
        error: Option<&str>,
        cutoff: Option<u64>,
    ) -> RoomThreads {
        let threads = list.threads();
        for thread in &threads {
            let root = &thread.root.event_id;
            match &thread.latest {
                Some(latest) => {
                    let reply = ReplyInfo {
                        timestamp_ms: latest.sent_ms,
                        is_own: latest.sender == self.room.own_user_id(),
                        is_mention: false,
                    };
                    self.saw_reply(root, reply).await;
                }
                None => {
                    self.track(root).await;
                }
            }
        }

        let unthreaded_ms = self.receipt_time(None).await;
        let mut unread = HashMap::new();
        let entries: Vec<(&OwnedEventId, &Tracked)> = self.threads.iter().collect();
        for chunk in entries.chunks(8) {
            let batch = futures_util::future::join_all(chunk.iter().map(|&(root, thread)| async {
                self.unread_of(root, thread, unthreaded_ms)
                    .await
                    .map(|state| (root.to_string(), state))
            }))
            .await;
            unread.extend(batch.into_iter().flatten());
        }

        let senders = threads
            .iter()
            .flat_map(|thread| std::iter::once(&thread.root).chain(&thread.latest))
            .map(|message| &*message.sender);
        self.names.prefetch(&distinct_users(senders)).await;
        let mut entries = Vec::with_capacity(threads.len());
        for thread in &threads {
            let mut entry = self.entry(thread, cutoff).await;
            entry.unread = unread.get(&entry.root_event_id).copied();
            entries.push(entry);
        }
        // Nothing is left of a thread whose latest message has expired.
        entries.retain(|entry| !is_expired(entry.last_activity_ms, cutoff));
        sort_threads(&mut entries);

        let list_state = match error {
            Some(error) => ThreadListState::Failed(error.to_owned()),
            None if loading => ThreadListState::Loading,
            None => ThreadListState::Ready {
                has_more: list.has_more(),
            },
        };
        RoomThreads {
            unread,
            list: entries,
            list_state,
        }
    }

    async fn entry(&mut self, thread: &Thread, cutoff: Option<u64>) -> ThreadListEntry {
        let Thread {
            root,
            latest,
            replies,
        } = thread;
        let snippet = |message: &Message| {
            message
                .content
                .as_ref()
                .map_or_else(|| t!("Unsupported message").to_owned(), content_snippet)
        };
        let (root_snippet, root_trust) = if is_expired(root.sent_ms, cutoff) {
            (t!("Original message not available").to_owned(), None)
        } else {
            let trust = self.names.look_up_warning(&root.trust).await;
            (snippet(root), trust)
        };
        let latest_trust = match latest {
            Some(latest) => self.names.look_up_warning(&latest.trust).await,
            None => None,
        };
        let latest_reply = latest.as_ref().map(|latest| {
            let sender = self.names.cached(&latest.sender);
            ThreadReply {
                sender: sender.name,
                sender_id: sender.id,
                sender_avatar: sender.avatar_url,
                sent_ms: latest.sent_ms,
                snippet: snippet(latest),
            }
        });
        ThreadListEntry {
            root_event_id: root.event_id.to_string(),
            root_sender: self.names.cached(&root.sender).name,
            root_sender_id: root.sender.to_string(),
            root_snippet,
            root_trust,
            reply_count: *replies,
            latest: latest_reply,
            latest_trust: if root.encrypted {
                latest_trust.map(trust::after_encrypted)
            } else {
                latest_trust
            },
            latest_sender_id: latest.as_ref().map(|latest| latest.sender.to_string()),
            last_activity_ms: latest.as_ref().unwrap_or(root).sent_ms,
            unread: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::SharedObservable;
    use tokio::time::timeout;

    #[test]
    fn a_reply_arriving_while_a_receipt_is_in_flight_stays_unread() {
        let displayed_ms = 10;
        let incoming = ReplyInfo {
            timestamp_ms: 20,
            is_own: false,
            is_mention: true,
        };
        let marked = marked_through(None, displayed_ms);
        let mut state = ThreadReadState {
            latest: Some(incoming),
            counted: ReplyCounts {
                messages: 1,
                mentions: 1,
            },
            read_up_to_ms: marked,
            ..Default::default()
        };
        assert_eq!(
            thread_unread(state),
            Some(ThreadUnread {
                count: 1,
                highlight: true
            })
        );
        let newer = marked_through(marked, incoming.timestamp_ms);
        state.read_up_to_ms = marked_through(newer, displayed_ms);
        assert_eq!(thread_unread(state), None);
    }

    #[tokio::test]
    async fn listening_to_counts_never_holds_up_a_sync() {
        let soon = Duration::from_secs(5);
        let counts = SharedObservable::new_async(0);
        let (threads, new) = mpsc::unbounded_channel();
        let changed = Arc::new(Notify::new());
        spawn(follow_counts(new, changed.clone()));
        let listener = counts.subscribe().await;
        threads.send(listener.map(|_| ()).boxed()).unwrap();
        // This test is the watcher, busy with something else all along.
        for count in 1..4 {
            let sync = timeout(soon, counts.write()).await.expect("a free lock");
            // The listener is in the queue when the sync is done.
            tokio::time::sleep(Duration::from_millis(5)).await;
            drop(sync);
            timeout(soon, counts.set(count)).await.expect("a free lock");
        }
        timeout(soon, changed.notified()).await.expect("a change");
    }

    #[test]
    fn thread_replies_are_detected_in_sync_timeline_events() {
        let plain = TimelineEvent::from_plaintext(
            Raw::from_json_string(
                r#"{"type":"m.room.message","content":{"msgtype":"m.text","body":"hi"}}"#
                    .to_owned(),
            )
            .unwrap(),
        );
        let reply = TimelineEvent::from_plaintext(
            Raw::from_json_string(
                r#"{"type":"m.room.message","content":{"msgtype":"m.text","body":"hi","m.relates_to":{"rel_type":"m.thread","event_id":"$root"}}}"#
                    .to_owned(),
            )
            .unwrap(),
        );
        assert!(!brings_thread_reply(&[]));
        assert!(!brings_thread_reply(std::slice::from_ref(&plain)));
        assert!(brings_thread_reply(&[plain, reply]));
    }
}
