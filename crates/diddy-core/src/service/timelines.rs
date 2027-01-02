//! Room timelines: building, caching, forwarding to the UI, receipts, typing.
//!
//! A child module of `service` so it can use `Core`'s private internals
//! without widening their visibility.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::tasks::{task::JoinHandle, time::Instant};
use anyhow::{Context, Result};
use futures_util::StreamExt as _;
use matrix_sdk::room::Receipts;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, OwnedTransactionId, RoomId, uint};
use matrix_sdk::{Client, Room, RoomState};
use matrix_sdk_ui::sync_service::SyncService;
use matrix_sdk_ui::timeline::{
    RoomExt as _, SendTarget, Timeline, TimelineEventFocusThreadMode, TimelineEventItemId,
    TimelineFocus, TimelineReadReceiptTracking, default_event_filter,
};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::oneshot;
use tracing::debug;

use super::pins::RoomPins;
use super::{Core, CoreEvent, CoreFuture};
use crate::events::RoomSummary;
use crate::quotes::Originals;
use crate::room_state::{self, ClientCounts, RoomCounts};
use crate::timeline::{
    NameCache, TimelineItem, TimelineUpdate, is_stable_poll_event, is_unknown_message_type,
    shows_in_timeline,
};
use crate::trust;

/// Built timelines kept alive: the open room and those left or prepared last,
/// so that going back to them needs no build. Others are dropped. A live
/// timeline holds every message that was loaded, parsed and as the server sent
/// it, and keeps the SDK from forgetting its copies. The UI shows the rooms that
/// were left last as they were while one is built again, see
/// [`Timelines::take_left`].
const MAX_CACHED_TIMELINES: usize = 8;
/// The most items the timelines that are not open may hold together, which is
/// what their memory goes by: as many as eight rooms nobody scrolled back in.
const MAX_IDLE_ITEMS: usize = 600;
/// Timelines kept however many items they hold, the open room among them:
/// scrolling far back in a room must not make every switch slow.
const MIN_CACHED_TIMELINES: usize = 3;

/// The most items of a dropped timeline that are loaded again from the store
/// when its room is opened: as many as the UI keeps of a room it left.
const MAX_RESTORED_ITEMS: usize = 600;
/// How long the first snapshot of a room waits for them. What takes longer
/// arrives like any other older messages.
const RESTORE_WAIT: Duration = Duration::from_millis(300);

/// How long after the session started the first rooms are prepared, and how
/// many: together with what is open they fit [`MIN_CACHED_TIMELINES`].
const PREPARE_AFTER: Duration = Duration::from_secs(2);
const PREPARED_ROOMS: usize = 2;
const _: () = assert!(PREPARED_ROOMS < MIN_CACHED_TIMELINES);

/// How many rooms the sync stays subscribed to, the one on screen among them. The SDK takes the
/// members of a newly subscribed room for missing and loads the whole list again, 1.6 MB for
/// 5000 members, so going back to one of these needs no request. Each makes every sync request
/// a little longer.
const KEPT_ROOMS: usize = 5;

/// The log target of what opening a room takes, step by step (`DIDDY_LOG=diddy::opening=debug`).
const OPENING: &str = "diddy::opening";

/// One room at a time: the one that is really opened must not wait for guesses.
static PREPARING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// The most items in a [`RoomMessages`]: some screens of messages.
const PREVIEW_ITEMS: usize = 80;

/// See [`Core::room_preview_messages`].
#[derive(Clone, Debug)]
pub struct RoomMessages {
    pub messages: Vec<TimelineItem>,
    /// The age at which the room's messages are hidden, as far as it is known.
    pub hide_after: Option<u64>,
}

/// Receipts are coalesced over this window; the latest event at the end wins.
const READ_RECEIPT_DEBOUNCE: Duration = Duration::from_millis(800);

/// Events requested per back-pagination.
pub const PAGINATION_BATCH: u16 = 30;

/// Events loaded around the target when a timeline opens at an event.
const CONTEXT_EVENTS: u16 = 30;

/// `T` is the SDK's timeline but for the tests.
pub(super) struct Timelines<T = Timeline> {
    inner: Mutex<TimelineCache<T>>,
    /// Numbers each request to show a room (live or at an event), so a slower
    /// older request cannot replace what a newer one shows.
    view_seq: AtomicU64,
    /// Held while the room subscriptions change, so that the SDK gets the
    /// choices in the order in which they were made.
    subscribing: tokio::sync::Mutex<()>,
}

struct TimelineCache<T> {
    entries: HashMap<OwnedRoomId, Entry<T>>,
    /// Monotonic counter for "least recently used".
    clock: u64,
    /// The newest request to show each room, see [`Timelines::view_seq`].
    latest_view: HashMap<OwnedRoomId, u64>,
    /// Held by whoever builds the timeline of a room.
    building: HashMap<OwnedRoomId, Arc<tokio::sync::Mutex<()>>>,
    /// How many items the timelines had that were dropped after their room was
    /// open, see [`Timelines::take_left`].
    left: HashMap<OwnedRoomId, usize>,
    /// The messages a timeline was opened around. The SDK has what it loaded
    /// there, see [`answers`].
    around: HashSet<OwnedEventId>,
    /// The rooms the sync was last told to subscribe to in this session, the one
    /// opened last at the end, see [`KEPT_ROOMS`].
    subscribed: Vec<OwnedRoomId>,
}

impl<T> Default for Timelines<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(TimelineCache {
                entries: HashMap::new(),
                clock: 0,
                latest_view: HashMap::new(),
                building: HashMap::new(),
                left: HashMap::new(),
                around: HashSet::new(),
                subscribed: Vec::new(),
            }),
            view_seq: AtomicU64::new(0),
            subscribing: tokio::sync::Mutex::new(()),
        }
    }
}

#[cfg(test)]
impl Timelines {
    /// Holds up every change of the room subscriptions, and with it an account
    /// going to the background, for the tests of switching accounts.
    pub(super) fn hold_subscriptions(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.subscribing.blocking_lock()
    }
}

impl<T> TimelineCache<T> {
    /// Drops the timeline of a room that is not open.
    fn drop_timeline(&mut self, room_id: &RoomId) {
        if let Some(entry) = self.entries.remove(room_id) {
            let items = entry.items.load(Ordering::Relaxed);
            if items > 0 {
                self.left.insert(room_id.to_owned(), items);
            }
        }
    }

    /// Stops all forwarding and drops the timelines, but not what the sync is
    /// subscribed to: that goes with the session.
    fn close_all(&mut self) {
        for entry in self.entries.values_mut() {
            entry.close();
        }
        self.entries.clear();
        self.building.clear();
        self.latest_view.clear();
        self.left.clear();
        // The SDK's caches go as well.
        self.around.clear();
    }

    /// Marks the room as the one used last.
    fn touch(&mut self, room_id: &RoomId) -> Option<&mut Entry<T>> {
        self.clock += 1;
        let entry = self.entries.get_mut(room_id)?;
        entry.last_used = self.clock;
        Some(entry)
    }

    /// Whether the UI shows the room or waits for it. Opening takes a while, a
    /// jump to an event a request: a timeline that goes in between would leave
    /// the UI waiting for messages that nobody sends.
    fn is_open(&self, room_id: &RoomId) -> bool {
        self.latest_view.contains_key(room_id)
    }

    /// Drops the timelines there is no room for, but never the one of `spared`.
    fn evict(&mut self, spared: &RoomId) {
        let usage: Vec<_> = self
            .entries
            .iter()
            .map(|(id, entry)| (id.clone(), entry.usage(self.is_open(id))))
            .collect();
        for id in to_evict(&usage) {
            if id != spared {
                self.drop_timeline(&id);
            }
        }
    }
}

/// Per-room cached mapping & state metadata kept alongside a cached timeline.
/// Cleared whenever the room's state, members, or device trust changes.
#[derive(Default)]
pub(super) struct RoomCache {
    pub names: HashMap<matrix_sdk::ruma::OwnedUserId, String>,
    pub avatars: HashMap<matrix_sdk::ruma::OwnedUserId, String>,
    pub mapped: Vec<(Arc<matrix_sdk_ui::timeline::TimelineItem>, TimelineItem)>,
    pub senders: Option<(
        serde_json::Value,
        crate::bot_announcements::RoomBots,
        crate::senders::RoomSenders,
    )>,
    pub permissions: Option<crate::message_actions::RoomPermissions>,
}

struct Entry<T> {
    timeline: Arc<T>,
    /// A timeline around one event that the UI shows instead of the live one
    /// (after jumping to an event that was not loaded). Sending, receipts and
    /// typing keep using the live timeline.
    focused: Option<Arc<T>>,
    last_used: u64,
    /// Forwarding tasks; non-empty while the UI has the room open.
    tasks: Vec<JoinHandle<()>>,
    reads: Arc<ReadQueue>,
    /// Items of the live timeline when the UI last heard of it; 0 if the room
    /// was only prepared.
    items: Arc<AtomicUsize>,
    /// The messages quoted in the live timeline that it does not have itself.
    originals: Originals,
    pins: Arc<RoomPins>,
    /// Cached names, mapped items, senders and permissions for fast room switches.
    cache: Arc<Mutex<RoomCache>>,
}

/// One batch per room. Take the target *before* starting the request so a
/// message seen while the network is busy starts the next batch. Only one
/// request may be on the wire at a time, even on a slow connection.
#[derive(Default)]
struct ReadQueue {
    pending: Mutex<Option<ReadBatch>>,
    sending: tokio::sync::Mutex<()>,
}

/// How a batch went, for each who asked for it.
type ReadOutcome = std::result::Result<(), String>;

/// The receipt waiting to be sent. A caller's own event may be sent by a request
/// that another caller started, so each one is told how that went.
struct ReadBatch {
    target: OwnedEventId,
    waiting: Vec<oneshot::Sender<ReadOutcome>>,
}

impl ReadBatch {
    fn answer<T>(self, result: &Result<T>) {
        for caller in self.waiting {
            let outcome = result
                .as_ref()
                .map(|_| ())
                .map_err(|err| format!("{err:#}"));
            // A caller that is gone wants no answer.
            let _ = caller.send(outcome);
        }
    }
}

impl ReadQueue {
    /// Returns true for the caller that should schedule the batch, and where
    /// the outcome of sending it arrives.
    fn enqueue(&self, event: OwnedEventId) -> (bool, oneshot::Receiver<ReadOutcome>) {
        let (caller, outcome) = oneshot::channel();
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let first = pending.is_none();
        match pending.as_mut() {
            Some(batch) => {
                batch.target = event;
                batch.waiting.push(caller);
            }
            None => {
                *pending = Some(ReadBatch {
                    target: event,
                    waiting: vec![caller],
                });
            }
        }
        (first, outcome)
    }

    fn take(&self) -> Option<ReadBatch> {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl<T> Entry<T> {
    fn usage(&self, open: bool) -> Usage {
        Usage {
            last_used: self.last_used,
            open,
            items: self.items.load(Ordering::Relaxed),
        }
    }

    fn close(&mut self) {
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

/// What decides whether a cached timeline is kept.
#[derive(Clone, Copy, Debug)]
struct Usage {
    last_used: u64,
    open: bool,
    items: usize,
}

/// Which cached rooms to drop, see [`MAX_CACHED_TIMELINES`]. Open rooms are
/// never dropped; of the others those used last stay.
fn to_evict<K: Clone>(entries: &[(K, Usage)]) -> Vec<K> {
    let mut kept = entries.iter().filter(|(_, usage)| usage.open).count();
    let mut items = 0;
    let mut idle: Vec<_> = entries.iter().filter(|(_, usage)| !usage.open).collect();
    idle.sort_by_key(|(_, usage)| std::cmp::Reverse(usage.last_used));
    idle.retain(|(_, usage)| {
        let keep = kept < MIN_CACHED_TIMELINES
            || kept < MAX_CACHED_TIMELINES && items + usage.items <= MAX_IDLE_ITEMS;
        if keep {
            kept += 1;
            items += usage.items;
        }
        !keep
    });
    idle.into_iter().map(|(key, _)| key.clone()).collect()
}

fn is_joined(client: &Client, room_id: &RoomId) -> bool {
    client
        .get_room(room_id)
        .is_some_and(|room| room.state() == RoomState::Joined)
}

fn joined_room(client: &Client, room_id: &RoomId) -> Result<Room> {
    let room = client.get_room(room_id).context("unknown room")?;
    anyhow::ensure!(room.state() == RoomState::Joined, "room is not joined");
    Ok(room)
}

/// What a room shows that is opened at an event: its `live` timeline, and what is `around` the
/// event unless the live one says that it has it. They load side by side, but nobody waits for the
/// server, or hears that it did not answer, for a message that is there.
async fn live_or_around<L, A>(
    live: impl Future<Output = Result<(L, bool)>>,
    around: impl Future<Output = Result<A>>,
) -> Result<(L, Option<A>)> {
    let mut live = std::pin::pin!(live);
    let mut around = std::pin::pin!(around);
    tokio::select! {
        // A live timeline that was kept is there at once: then the server is not even asked.
        biased;
        result = &mut live => {
            let (live, has_event) = result?;
            let around = if has_event { None } else { Some(around.await?) };
            Ok((live, around))
        }
        result = &mut around => {
            let (live, has_event) = live.await?;
            let around = if has_event { None } else { Some(result?) };
            Ok((live, around))
        }
    }
}

/// The rooms to stay subscribed to once `opened` is shown: it goes to the end of `kept`, rooms
/// the user left go, and so do those opened longest ago.
fn rooms_to_keep<K: Clone + PartialEq>(
    kept: &[K],
    opened: &K,
    joined: impl Fn(&K) -> bool,
) -> Vec<K> {
    let mut rooms: Vec<K> = kept
        .iter()
        .filter(|room| *room != opened && joined(room))
        .cloned()
        .collect();
    rooms.push(opened.clone());
    rooms.drain(..rooms.len().saturating_sub(KEPT_ROOMS));
    rooms
}

/// The rooms that are most likely opened next: those with unread messages,
/// then the others, the most recently active first.
pub fn rooms_to_prepare(rooms: &[RoomSummary], max: usize) -> Vec<String> {
    let mut rooms: Vec<&RoomSummary> = rooms.iter().collect();
    rooms.sort_by_key(|room| {
        std::cmp::Reverse((
            room.unread_highlights > 0,
            room.unread_notifications > 0,
            room.recency,
        ))
    });
    rooms.iter().take(max).map(|room| room.id.clone()).collect()
}

impl<T> Timelines<T> {
    fn lock(&self) -> MutexGuard<'_, TimelineCache<T>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, room_id: &RoomId) -> Option<Arc<T>> {
        Some(self.lock().touch(room_id)?.timeline.clone())
    }

    /// The live timeline of the room, without counting as use of it.
    fn live(&self, room_id: &RoomId) -> Option<Arc<T>> {
        Some(self.lock().entries.get(room_id)?.timeline.clone())
    }

    /// The rooms to subscribe to now that request `seq` shows `room_id`, or
    /// `None` if a newer request took its place.
    fn subscribe(
        &self,
        room_id: &RoomId,
        seq: u64,
        joined: impl Fn(&RoomId) -> bool,
    ) -> Option<Vec<OwnedRoomId>> {
        let mut cache = self.lock();
        if cache.latest_view.get(room_id) != Some(&seq) {
            return None;
        }
        let opened = room_id.to_owned();
        cache.subscribed = rooms_to_keep(&cache.subscribed, &opened, |room| joined(room));
        Some(cache.subscribed.clone())
    }

    /// Lets go of the rooms that are not on screen and that `stays` refuses.
    /// The rooms to subscribe to then, or `None` if all of them stay.
    fn let_go(&self, stays: impl Fn(&RoomId) -> bool) -> Option<Vec<OwnedRoomId>> {
        let mut cache = self.lock();
        let TimelineCache {
            subscribed,
            latest_view,
            ..
        } = &mut *cache;
        let before = subscribed.len();
        subscribed.retain(|room| latest_view.contains_key(room) || stays(room));
        (subscribed.len() != before).then(|| subscribed.clone())
    }

    /// The lock to hold while building the timeline of `room_id`.
    fn building(&self, room_id: &RoomId) -> Arc<tokio::sync::Mutex<()>> {
        self.lock()
            .building
            .entry(room_id.to_owned())
            .or_default()
            .clone()
    }

    /// Stores `timeline` unless another task was faster; returns the stored one.
    fn insert(&self, room_id: OwnedRoomId, timeline: Arc<T>) -> Arc<T> {
        let mut cache = self.lock();
        cache.clock += 1;
        let clock = cache.clock;
        let stored = cache
            .entries
            .entry(room_id.clone())
            .or_insert_with(|| Entry {
                timeline,
                focused: None,
                last_used: clock,
                tasks: Vec::new(),
                reads: Arc::default(),
                items: Arc::default(),
                originals: Originals::default(),
                pins: Arc::default(),
                cache: Arc::default(),
            })
            .timeline
            .clone();
        // The UI has not opened it yet.
        cache.evict(&room_id);
        stored
    }

    /// Recheck ownership and spawn under the same lock as close_view.
    /// A late open must not resurrect tasks and make a room unevictable.
    fn start_tasks(&self, room_id: &RoomId, seq: u64, start: impl FnOnce() -> Vec<JoinHandle<()>>) {
        let mut cache = self.lock();
        if cache.latest_view.get(room_id) == Some(&seq)
            && let Some(entry) = cache.entries.get_mut(room_id)
        {
            entry.close();
            entry.tasks = start();
        }
    }

    /// Stops forwarding the room and drops a timeline opened at an event; the
    /// live timeline stays cached. What was loaded while it was open now counts
    /// against [`MAX_IDLE_ITEMS`].
    fn close_view(&self, room_id: &RoomId) {
        let mut cache = self.lock();
        cache.latest_view.remove(room_id);
        if let Some(entry) = cache.touch(room_id) {
            entry.close();
            entry.focused = None;
            cache.evict(room_id);
        }
    }

    /// Records a new request to show `room_id` and returns its number.
    fn begin_view(&self, room_id: &RoomId) -> u64 {
        let seq = self.view_seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.lock().latest_view.insert(room_id.to_owned(), seq);
        seq
    }

    /// Whether `seq` is still the newest request to show `room_id`.
    #[cfg(test)]
    fn is_latest_view(&self, room_id: &RoomId, seq: u64) -> bool {
        self.lock().latest_view.get(room_id) == Some(&seq)
    }

    /// Stops forwarding what the room shows and sets the timeline it shows
    /// next: `None` for the live one. Returns `false`, changing nothing, if a
    /// newer request to show the room came in meanwhile.
    fn switch_view(&self, room_id: &RoomId, seq: u64, focused: Option<Arc<T>>) -> bool {
        let mut cache = self.lock();
        if cache.latest_view.get(room_id) != Some(&seq) {
            return false;
        }
        let Some(entry) = cache.entries.get_mut(room_id) else {
            return false;
        };
        entry.close();
        entry.focused = focused;
        true
    }

    /// Builds a timeline of the messages around `target`. May be given up at any time.
    async fn build_around(&self, room: &Room, target: OwnedEventId) -> Result<Timeline> {
        if !self.lock().around.contains(&target) {
            answers(room, &target).await?;
        }
        // In a task of its own, which goes on when nobody waits any more: a load
        // that did not finish would never work again, see [`answers`].
        let (of, around) = (room.clone(), target.clone());
        let timeline = crate::tasks::spawn(async move { build_timeline_around(&of, around).await })
            .await
            .map_err(crate::tasks::error)??;
        self.lock().around.insert(target);
        Ok(timeline)
    }

    /// The timeline the UI shows and pages through: the one around an event
    /// if the room was opened at one, otherwise the live one.
    fn shown(&self, room_id: &RoomId) -> Option<Arc<T>> {
        let cache = self.lock();
        let entry = cache.entries.get(room_id)?;
        Some(
            entry
                .focused
                .clone()
                .unwrap_or_else(|| entry.timeline.clone()),
        )
    }

    /// Drops the timelines of the rooms that are not open.
    pub(super) fn drop_idle(&self) {
        let mut cache = self.lock();
        let idle: Vec<_> = cache
            .entries
            .keys()
            .filter(|id| !cache.is_open(id))
            .cloned()
            .collect();
        for id in idle {
            cache.drop_timeline(&id);
        }
    }

    /// How many items to load again so that the room shows what it showed when
    /// it was left; asked once per opening.
    fn take_left(&self, room_id: &RoomId) -> usize {
        self.lock()
            .left
            .remove(room_id)
            .unwrap_or(0)
            .min(MAX_RESTORED_ITEMS)
    }

    /// The counter of the room's items, if its timeline is cached.
    fn item_counter(&self, room_id: &RoomId) -> Option<Arc<AtomicUsize>> {
        Some(self.lock().entries.get(room_id)?.items.clone())
    }

    /// The quoted messages that were loaded for the room's live timeline.
    fn originals(&self, room_id: &RoomId) -> Originals {
        let cache = self.lock();
        let entry = cache.entries.get(room_id);
        entry.map_or_else(Originals::default, |entry| entry.originals.clone())
    }

    /// What is known of the room's pinned messages.
    pub(super) fn pins(&self, room_id: &RoomId) -> Arc<RoomPins> {
        let cache = self.lock();
        let entry = cache.entries.get(room_id);
        entry.map_or_else(Arc::default, |entry| entry.pins.clone())
    }

    /// Cached per-room metadata and mapped items for `room_id`, if its timeline is cached.
    pub(super) fn room_cache(&self, room_id: &RoomId) -> Option<Arc<Mutex<RoomCache>>> {
        Some(self.lock().entries.get(room_id)?.cache.clone())
    }

    /// Drops cached per-room metadata and mapped items for `room_id`.
    pub(super) fn invalidate_room_caches(&self, room_id: &RoomId) {
        let cache = self
            .lock()
            .entries
            .get(room_id)
            .map(|entry| entry.cache.clone());
        if let Some(cache) = cache {
            *cache.lock().unwrap_or_else(PoisonError::into_inner) = RoomCache::default();
        }
    }

    /// Drops cached per-room metadata and mapped items for all cached timelines.
    pub(super) fn invalidate_all_room_caches(&self) {
        let caches: Vec<_> = self
            .lock()
            .entries
            .values()
            .map(|entry| entry.cache.clone())
            .collect();
        for cache in caches {
            *cache.lock().unwrap_or_else(PoisonError::into_inner) = RoomCache::default();
        }
    }

    /// The rooms with a live timeline, and the items of all of them.
    pub(super) fn size(&self) -> (usize, usize) {
        let cache = self.lock();
        let items = cache
            .entries
            .values()
            .map(|entry| entry.items.load(Ordering::Relaxed))
            .sum();
        (cache.entries.len(), items)
    }

    fn read_state(&self, room_id: &RoomId) -> Option<(Arc<T>, Arc<ReadQueue>)> {
        let cache = self.lock();
        let entry = cache.entries.get(room_id)?;
        Some((entry.timeline.clone(), entry.reads.clone()))
    }

    pub(super) fn clear(&self) {
        let mut cache = self.lock();
        cache.close_all();
        cache.subscribed.clear();
    }

    /// For an account that leaves the screen and goes on syncing: of its
    /// subscribed rooms only the one it showed stays, or each sync would go on
    /// being longer for rooms nobody looks at. Returns what to subscribe to
    /// then, or `None` if that does not change.
    fn leave_screen(&self) -> Option<Vec<OwnedRoomId>> {
        let shown = self.let_go(|_| false);
        self.lock().close_all();
        shown
    }
}

impl Core {
    /// Starts streaming the room's timeline as [`CoreEvent::Timeline`] (first a
    /// snapshot, then diffs), its pinned messages as [`CoreEvent::Pins`] and its
    /// typing notices as [`CoreEvent::Typing`].
    /// If the room was opened at an event, goes back to the live timeline.
    pub fn open_room(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        let parsed = RoomId::parse(&room_id);
        let seq = parsed
            .as_ref()
            .map(|id| self.inner.timelines.begin_view(id))
            .ok();
        self.run(async move { core.open_room_inner(&parsed?, seq.unwrap_or(0), None).await })
    }

    /// Like [`Core::open_room`], for jumping to a message that is not loaded: if
    /// the live timeline does not have `event_id`, streams one around it instead
    /// (loaded with `/context` if needed). The snapshot says which one it is.
    /// Page with [`Core::paginate_backwards`] and [`Core::paginate_forwards`];
    /// [`Core::open_room`] goes back to live.
    /// On failure the room keeps showing what it showed.
    pub fn open_room_at(&self, room_id: String, event_id: String) -> CoreFuture<()> {
        let core = self.clone();
        let parsed = RoomId::parse(&room_id);
        let seq = parsed
            .as_ref()
            .map(|id| self.inner.timelines.begin_view(id))
            .ok();
        self.run(async move {
            let room_id = parsed?;
            let event_id = EventId::parse(&event_id)?;
            core.open_room_inner(&room_id, seq.unwrap_or(0), Some(event_id))
                .await
        })
    }

    /// Stops the streams of [`Core::open_room`]. The timeline stays cached.
    pub fn close_room(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        // Order close with begin_view at the call site. The async work
        // below may run after the user has already reopened this room.
        let parsed = RoomId::parse(&room_id);
        if let Ok(id) = &parsed {
            self.inner.timelines.close_view(id);
        }
        self.run(async move {
            parsed?;
            // The room stays subscribed, so that going back to it needs no
            // request, unless the user left it. Every change of the subscriptions
            // makes the sync ask again, and drop what it is just receiving.
            core.change_subscriptions(|timelines, client| {
                timelines.let_go(|room| is_joined(client, room))
            })
            .await;
            Ok(())
        })
    }

    /// Subscribes the sync to the rooms `choose` returns, if it returns any.
    async fn change_subscriptions(
        &self,
        choose: impl FnOnce(&Timelines, &Client) -> Option<Vec<OwnedRoomId>>,
    ) {
        let _turn = self.inner.timelines.subscribing.lock().await;
        let Some(sync) = self.sync_service().await else {
            return;
        };
        let rooms = sync.room_list_service();
        if let Some(chosen) = choose(&self.inner.timelines, rooms.client()) {
            let chosen: Vec<&RoomId> = chosen.iter().map(AsRef::as_ref).collect();
            rooms.set_room_subscriptions(&chosen).await;
        }
    }

    /// See [`Timelines::leave_screen`]. In one turn, so that no room being
    /// opened widens the subscriptions again.
    pub(super) async fn leave_timelines(&self) {
        self.change_subscriptions(|timelines, _| timelines.leave_screen())
            .await;
        // Without a sync there was no turn.
        self.inner.timelines.lock().close_all();
    }

    /// Only the rooms on screen stay subscribed: the others were kept to show
    /// faster when the user goes back to them.
    pub(super) async fn subscribe_only_shown(&self) {
        self.change_subscriptions(|timelines, _| timelines.let_go(|_| false))
            .await;
    }

    /// Loads older events into the timeline the room shows. Resolves to `true`
    /// once the start of the room is reached.
    pub fn paginate_backwards(&self, room_id: String, count: u16) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let timeline = core.shown_timeline(&RoomId::parse(&room_id)?).await?;
            timeline
                .paginate_backwards(count)
                .await
                .map_err(crate::tasks::error)
        })
    }

    /// Loads newer events into a timeline opened at an event (see
    /// [`Core::open_room_at`]). Resolves to `true` once the newest event is
    /// loaded; always for the live timeline.
    pub fn paginate_forwards(&self, room_id: String, count: u16) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let timeline = core.shown_timeline(&RoomId::parse(&room_id)?).await?;
            timeline
                .paginate_forwards(count)
                .await
                .map_err(crate::tasks::error)
        })
    }

    /// Not the lock around it: whoever holds that while waiting for the sync or
    /// the store keeps every other command from its client.
    pub(crate) async fn sync_service(&self) -> Option<Arc<SyncService>> {
        let active = self.inner.active.lock().await;
        active.as_ref().map(|active| active.sync.clone())
    }

    async fn shown_timeline(&self, room_id: &RoomId) -> Result<Arc<Timeline>> {
        if let Some(timeline) = self.inner.timelines.shown(room_id) {
            return Ok(timeline);
        }
        Ok(self.timeline_for(room_id).await?.0)
    }

    /// Marks only the events the user actually saw. A message received after
    /// switching rooms or losing focus must not advance a pending receipt.
    /// The room counts as read at once, the receipt follows.
    pub fn mark_room_read_through(&self, room_id: String, event_id: String) -> CoreFuture<()> {
        // Enqueue in UI order, before spawning tasks on the worker pool.
        let room_id = match RoomId::parse(room_id) {
            Ok(id) => id,
            Err(err) => return Box::pin(async move { Err(err.into()) }),
        };
        let Some((timeline, reads)) = self.inner.timelines.read_state(&room_id) else {
            return Box::pin(async { Ok(()) });
        };
        let event = match EventId::parse(event_id) {
            Ok(event) => event,
            Err(err) => return Box::pin(async move { Err(err.into()) }),
        };
        let (first, outcome) = reads.enqueue(event.clone());
        let ticket = self.local_reads().ticket();
        let core = self.clone();
        self.run(async move {
            let room = timeline.room().clone();
            core.count_as_read(&room, ticket, event).await;
            if first {
                crate::tasks::time::sleep(READ_RECEIPT_DEBOUNCE).await;
                let _guard = reads.sending.lock().await;
                if let Some(batch) = reads.take() {
                    let public = core.inner.public_receipts.load(Ordering::Relaxed);
                    let result = timeline
                        .send_multiple_receipts(read_receipts(batch.target.clone(), public))
                        .await
                        .map_err(crate::tasks::error);
                    batch.answer(&result);
                }
            }
            let result = outcome
                .await
                .context("the read receipt was not sent")
                .and_then(|sent| sent.map_err(anyhow::Error::msg));
            if result.is_err() {
                core.count_again(&room, ticket);
            }
            result
        })
    }

    /// Takes what the user saw off the room's badge before the server knows, see
    /// [`room_state::LocalReads`].
    async fn count_as_read(&self, room: &Room, ticket: u64, target: OwnedEventId) {
        // Without the event there is no telling what came after it: then the badge waits for
        // the receipt.
        if let Some((counts, unseen)) = room_state::counts_at(room, &target).await {
            self.local_reads()
                .mark(room.room_id(), ticket, Some(target), &counts, unseen);
            self.emit_counts(&room.client());
        }
    }

    /// The read with this ticket did not reach the server.
    fn count_again(&self, room: &Room, ticket: u64) {
        self.local_reads().failed(room.room_id(), ticket);
        self.emit_counts(&room.client());
    }

    /// Explicit "Mark as Read" includes everything in the live timeline,
    /// even while the user is looking at history.
    pub fn mark_room_read(&self, room_id: String) -> CoreFuture<()> {
        self.mark_rooms_read(vec![room_id])
    }

    /// Mark every unread room in Home or a space, or a single selected room.
    pub fn mark_rooms_read(&self, room_ids: Vec<String>) -> CoreFuture<()> {
        let core = self.clone();
        let ticket = self.local_reads().ticket();
        self.run(async move {
            let client = core.client().await?;
            core.count_all_as_read(&client, ticket, &room_ids);
            mark_read_batch(&room_ids, |id| core.mark_one_read(&client, id, ticket)).await
        })
    }

    /// All rooms at once: their receipts go out a few at a time.
    fn count_all_as_read(&self, client: &Client, ticket: u64, room_ids: &[String]) {
        for room_id in room_ids {
            let Some(room) = RoomId::parse(room_id)
                .ok()
                .and_then(|id| client.get_room(&id))
                .filter(|room| room.state() == RoomState::Joined)
            else {
                continue;
            };
            let counts = RoomCounts::of(&room);
            self.local_reads()
                .mark(room.room_id(), ticket, None, &counts, ClientCounts::NONE);
        }
        self.emit_counts(client);
    }

    async fn mark_one_read(&self, client: &Client, room_id: &str, ticket: u64) -> Result<()> {
        let room_id = RoomId::parse(room_id)?;
        let room = client.get_room(&room_id).context("unknown room")?;
        if room.state() != RoomState::Joined {
            return Ok(());
        }
        let sent = self.send_newest_read(&room).await;
        if !matches!(sent, Ok(true)) {
            self.count_again(&room, ticket);
        }
        sent.map(|_| ())
    }

    /// Whether there was an event to send a receipt for.
    async fn send_newest_read(&self, room: &Room) -> Result<bool> {
        let Some((timeline, reads)) = self.inner.timelines.read_state(room.room_id()) else {
            // No timeline only for this: building one reads the room's messages.
            let public = self.inner.public_receipts.load(Ordering::Relaxed);
            let Some(target) = room_state::newest_event(room).await else {
                room.set_unread_flag(false)
                    .await
                    .map_err(crate::tasks::error)?;
                return Ok(false);
            };
            room.send_multiple_receipts(read_receipts(target, public))
                .await
                .map_err(crate::tasks::error)?;
            return Ok(true);
        };
        let _guard = reads.sending.lock().await;
        // An explicit read supersedes any queued automatic read.
        let queued = reads.take();
        let public = self.inner.public_receipts.load(Ordering::Relaxed);
        let result = send_read_receipts(&timeline, public).await;
        if let Some(batch) = queued {
            batch.answer(&result);
        }
        result
    }

    /// Tells the room whether the user is typing. The SDK suppresses repeated
    /// requests, so calling this on every keystroke is cheap on the network.
    pub fn set_typing(&self, room_id: String, typing: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            if typing && !core.inner.send_typing.load(Ordering::Relaxed) {
                return Ok(());
            }
            // Not through the timeline: building one only for this would read
            // the room's messages.
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .filter(|room| room.state() == RoomState::Joined)
                .context("room is not joined")?;
            room.typing_notice(typing)
                .await
                .map_err(crate::tasks::error)?;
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
            timeline
                .retry_send(&id, SendTarget::Event)
                .await
                .map_err(crate::tasks::error)?;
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
            timeline
                .abort_send(&id, SendTarget::Event)
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Sends through the timeline so the message shows up as a local echo.
    pub(crate) async fn send_content(
        &self,
        room_id: &RoomId,
        content: matrix_sdk::ruma::events::room::message::RoomMessageEventContent,
    ) -> Result<()> {
        let (timeline, room) = self.timeline_for(room_id).await?;
        crate::outgoing::check_length(&content, 1, &room)?;
        timeline
            .send(content.into())
            .await
            .map_err(crate::tasks::error)?;
        Ok(())
    }

    pub(crate) async fn timeline_for(&self, room_id: &RoomId) -> Result<(Arc<Timeline>, Room)> {
        let room = joined_room(&self.client().await?, room_id)?;
        let timelines = &self.inner.timelines;
        if let Some(timeline) = timelines.get(room_id) {
            return Ok((timeline, room));
        }
        // Building takes long (the SDK reads the sender and the receipts of
        // each message on its own), and opening a room asks for its timeline
        // from several places: they all wait for the one that came first,
        // which may be [`Self::prepare_room`].
        let building = timelines.building(room_id);
        let _building = building.lock().await;
        if let Some(timeline) = timelines.get(room_id) {
            return Ok((timeline, room));
        }
        // Remove the mutex entry even if building is cancelled mid-await.
        struct BuildingGuard<'a> {
            timelines: &'a Timelines,
            room_id: OwnedRoomId,
            building: Arc<tokio::sync::Mutex<()>>,
        }
        impl Drop for BuildingGuard<'_> {
            fn drop(&mut self) {
                let mut cache = self.timelines.lock();
                if cache
                    .building
                    .get(&self.room_id)
                    .is_some_and(|entry| Arc::ptr_eq(entry, &self.building))
                {
                    cache.building.remove(&self.room_id);
                }
            }
        }
        let _guard = BuildingGuard {
            timelines,
            room_id: room_id.to_owned(),
            building: building.clone(),
        };
        let built = build_timeline(&room).await;
        let timeline =
            built.map(|timeline| timelines.insert(room_id.to_owned(), Arc::new(timeline)));
        Ok((timeline?, room))
    }

    /// Builds the timeline of a room that is likely to be opened next, so
    /// that opening it shows its messages at once.
    pub fn prepare_room(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            let _one = PREPARING.acquire().await?;
            core.timeline_for(&room_id).await?;
            Ok(())
        })
    }

    /// The newest messages of a room as the store has them, to show in the
    /// moment the room is opened. Unlike [`Self::prepare_room`] it keeps no
    /// timeline in memory, and nothing waits for the server.
    pub fn room_preview_messages(&self, room_id: String) -> CoreFuture<RoomMessages> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            let _one = PREPARING.acquire().await?;
            let room = core.client().await?.get_room(&room_id);
            let room = room
                .filter(|room| room.state() == RoomState::Joined)
                .context("room is not joined")?;
            let timeline = match core.inner.timelines.live(&room_id) {
                Some(timeline) => timeline,
                // Not shared: it goes again, and must not push out one that was opened.
                None => Arc::new(build_timeline(&room).await?),
            };
            let items = timeline.items().await;
            let newest = items.iter().skip(items.len().saturating_sub(PREVIEW_ITEMS));
            let messages = NameCache::new(room.clone()).map_items(newest).await;
            Ok(RoomMessages {
                messages,
                hide_after: core.expected_retention(&room).await,
            })
        })
    }

    /// [`Self::prepare_room`] for the rooms people go to first after a start,
    /// once the start is over.
    pub(super) async fn prepare_first_rooms(self) {
        crate::tasks::time::sleep(PREPARE_AFTER).await;
        if !self.is_on_screen() {
            return;
        }
        for room_id in rooms_to_prepare(&self.known_rooms(), PREPARED_ROOMS) {
            if let Err(err) = self.prepare_room(room_id).await {
                debug!("preparing a room failed: {err:#}");
            }
        }
    }

    async fn open_room_inner(
        &self,
        room_id: &RoomId,
        seq: u64,
        at_event: Option<matrix_sdk::ruma::OwnedEventId>,
    ) -> Result<()> {
        let room_id = room_id.to_owned();
        let started = Instant::now();
        let cached = self.inner.timelines.live(&room_id).is_some();
        let live = async {
            let live = self.timeline_for(&room_id).await?;
            debug!(target: OPENING, %room_id, cached, "timeline ready after {:?}", started.elapsed());
            anyhow::Ok(live)
        };
        let ((timeline, room), focused) = match at_event {
            Some(target) => {
                let room = joined_room(&self.client().await?, &room_id)?;
                let around = self.inner.timelines.build_around(&room, target.clone());
                let live = async {
                    let live = live.await?;
                    let has_event = shows_in_room(&live.0, &target).await;
                    anyhow::Ok((live, has_event))
                };
                let (live, around) = live_or_around(live, around).await?;
                (live, around.map(Arc::new))
            }
            None => (live.await?, None),
        };
        // Stops the old forwarding before the new snapshot goes out, so no
        // diff of the timeline shown before lands on the new items.
        if !self
            .inner
            .timelines
            .switch_view(&room_id, seq, focused.clone())
        {
            debug!(%room_id, "a newer request to show the room came first");
            return Ok(());
        }
        let names = match &focused {
            Some(_) => NameCache::for_part(room.clone(), &timeline),
            None => NameCache::new(room.clone())
                .with_originals(self.inner.timelines.originals(&room_id)),
        };
        let around = focused.is_some();
        let shown = focused.unwrap_or_else(|| timeline.clone());
        let pins = self.inner.timelines.pins(&room_id);
        self.inner.timelines.start_tasks(&room_id, seq, || {
            vec![
                self.watch_threads(room.clone(), timeline),
                self.spawn(self.clone().forward_timeline(
                    room_id.clone(),
                    shown,
                    around,
                    names,
                    room.clone(),
                )),
                self.spawn(self.clone().forward_senders(room.clone())),
                self.spawn(self.clone().forward_pins(room.clone(), pins)),
                self.spawn(self.clone().forward_typing(room_id.clone(), room)),
            ]
        });
        // After the tasks: what is known already shows without waiting for the
        // sync, which may be busy. The subscription makes sliding sync deliver
        // this room's events even if it is far down the room list.
        self.change_subscriptions(|timelines, client| {
            timelines.subscribe(&room_id, seq, |room| is_joined(client, room))
        })
        .await;
        debug!(target: OPENING, %room_id, "subscribed after {:?}", started.elapsed());
        Ok(())
    }

    /// `around`: the timeline is one around an event, not the live one.
    async fn forward_timeline(
        self,
        room_id: OwnedRoomId,
        timeline: Arc<Timeline>,
        around: bool,
        mut names: NameCache,
        room: Room,
    ) {
        // `None` for a timeline around an event: only the live one is restored.
        let started = Instant::now();
        let counter = self
            .inner
            .timelines
            .read_state(&room_id)
            .filter(|(live, _)| Arc::ptr_eq(live, &timeline))
            .and_then(|_| self.inner.timelines.item_counter(&room_id));
        if counter.is_some() {
            let wanted = self.inner.timelines.take_left(&room_id);
            let restore = self.spawn(restore_history(timeline.clone(), wanted));
            // Too slow: it goes on, and what it finds arrives as older messages do.
            let _ = crate::tasks::time::timeout(RESTORE_WAIT, restore).await;
        }
        let count = |items: usize| {
            if let Some(counter) = &counter {
                counter.store(items, Ordering::Relaxed);
            }
        };
        let restored = started.elapsed();
        let (mut items, stream) = timeline.subscribe().await;
        let read_up_to = timeline.fully_read_event_id().map(|id| id.to_string());
        count(items.len());
        // Before the first look at the marks, or a change in between is lost.
        let mut trust_changes = std::pin::pin!(trust::refresh::changes(&room.client()).await);
        let (on_loaded, loaded) = async_channel::unbounded();
        let mut deleted = names.deleted_originals();
        let mut retention = self.watch_retention(room).await;
        let mut connected = self.inner.connected.subscribe();
        let room_cache = (!around)
            .then(|| self.inner.timelines.room_cache(&room_id))
            .flatten();
        let snapshot = if let Some(cache) = &room_cache {
            let (cached_names, cached_avatars, prev_mapped) = {
                let guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
                (
                    guard.names.clone(),
                    guard.avatars.clone(),
                    guard.mapped.clone(),
                )
            };
            names.seed_names(&cached_names, &cached_avatars);
            let mapped = names.map_items_cached(items.iter(), &prev_mapped).await;
            let cacheable: Vec<_> = items
                .iter()
                .zip(mapped.iter())
                .filter(|(sdk, _)| names.is_cacheable(sdk))
                .map(|(sdk, item)| (sdk.clone(), item.clone()))
                .collect();
            let (cur_names, cur_avatars) = names.cached_names();
            let mut guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
            guard.names = cur_names.clone();
            guard.avatars = cur_avatars.clone();
            guard.mapped = cacheable;
            mapped
        } else {
            names.map_items(items.iter()).await
        };
        names.want_failed_originals();
        self.load_originals(&mut names, &on_loaded);
        let room = room_id.to_string();
        let hide_after = *retention.borrow_and_update();
        debug!(
            target: OPENING,
            %room_id,
            items = items.len(),
            around,
            "snapshot after {:?}, {restored:?} of it for its history",
            started.elapsed()
        );
        for update in [
            TimelineUpdate::Retention(hide_after),
            TimelineUpdate::Snapshot {
                items: snapshot,
                around,
                read_up_to,
            },
        ] {
            self.emit(CoreEvent::Timeline {
                room_id: room.clone(),
                update,
            });
        }
        let mut stream = Box::pin(stream);
        let mut watching = true;
        loop {
            let update = tokio::select! {
                diffs = stream.next() => {
                    let Some(diffs) = diffs else { break };
                    for diff in &diffs {
                        diff.clone().apply(&mut items);
                    }
                    count(items.len());
                    let mut diffs = names.map_diffs(diffs).await;
                    diffs.extend(names.refresh_stable_polls(&items));
                    self.load_originals(&mut names, &on_loaded);
                    TimelineUpdate::Diffs(diffs)
                }
                Ok(id) = loaded.recv() => {
                    let diffs = names.show_original(&items, &id).await;
                    if diffs.is_empty() {
                        continue;
                    }
                    if let Some(cache) = &room_cache {
                        cache.lock().unwrap_or_else(PoisonError::into_inner).mapped.clear();
                    }
                    TimelineUpdate::Diffs(diffs)
                }
                Ok(()) = connected.changed() => {
                    names.want_failed_originals();
                    self.load_originals(&mut names, &on_loaded);
                    continue;
                }
                Ok(id) = deleted.recv() => {
                    let diffs = names.show_original(&items, &id).await;
                    if diffs.is_empty() {
                        continue;
                    }
                    if let Some(cache) = &room_cache {
                        cache.lock().unwrap_or_else(PoisonError::into_inner).mapped.clear();
                    }
                    TimelineUpdate::Diffs(diffs)
                }
                Some(changed) = trust_changes.next() => {
                    let diffs = names.refresh_marks(&items, &changed).await;
                    if diffs.is_empty() {
                        continue;
                    }
                    if let Some(cache) = &room_cache {
                        cache.lock().unwrap_or_else(PoisonError::into_inner).mapped.clear();
                    }
                    TimelineUpdate::Diffs(diffs)
                }
                changed = retention.changed(), if watching => {
                    if changed.is_err() {
                        watching = false;
                        continue;
                    }
                    TimelineUpdate::Retention(*retention.borrow_and_update())
                }
            };
            self.emit(CoreEvent::Timeline {
                room_id: room.clone(),
                update,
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
                    names.prefetch(&user_ids).await;
                    let mut users = Vec::with_capacity(user_ids.len());
                    for user_id in &user_ids {
                        users.push(names.resolve(user_id).await);
                    }
                    self.emit(CoreEvent::Typing {
                        room_id: room_id.to_string(),
                        users,
                        user_ids: user_ids.iter().map(ToString::to_string).collect(),
                    });
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    }
}

/// Limit concurrent requests to the homeserver.
const MARK_READ_CONCURRENCY: usize = 4;

/// Keep sending even if a room is slow or fails. Report the first failure in
/// input order, regardless of which request finished first.
async fn mark_read_batch<'a, F: Future<Output = Result<()>>>(
    room_ids: &'a [String],
    mark: impl Fn(&'a str) -> F,
) -> Result<()> {
    if let [room_id] = room_ids {
        return mark(room_id).await.inspect_err(|err| {
            tracing::warn!("marking {room_id} as read failed: {err:#}");
        });
    }
    // Uncached rooms have no shared receipt queue. Never send twice to one
    // room in the same batch, even if it appeared under two subspaces.
    let mut seen = HashSet::new();
    let requests = (0..room_ids.len()).filter_map(|index| {
        let id = &room_ids[index];
        if !seen.insert(id) {
            return None;
        }
        let request = mark(id);
        Some(async move { (index, request.await) })
    });
    let mut results = futures_util::stream::iter(requests).buffer_unordered(MARK_READ_CONCURRENCY);
    let mut first_error = None;
    while let Some((index, result)) = results.next().await {
        if let Err(err) = result {
            tracing::warn!("marking {} as read failed: {err:#}", room_ids[index]);
            if first_error.as_ref().is_none_or(|(first, _)| index < *first) {
                first_error = Some((index, err));
            }
        }
    }
    first_error.map_or(Ok(()), |(_, err)| Err(err))
}

/// Loads older messages until the timeline has `wanted` items: as many as it
/// had when it was dropped, so they are in the store.
async fn restore_history(timeline: Arc<Timeline>, wanted: usize) {
    let mut items = timeline.items().await.len();
    while items < wanted {
        match timeline.paginate_backwards(PAGINATION_BATCH).await {
            Ok(false) => {}
            Ok(true) => return,
            Err(err) => {
                debug!("restoring the history of a room failed: {err:#}");
                return;
            }
        }
        let now = timeline.items().await.len();
        if now <= items {
            return;
        }
        items = now;
    }
}

/// The room's main timeline as the room view shows it.
async fn build_timeline(room: &Room) -> Result<Timeline> {
    room.timeline_builder()
        .with_focus(TimelineFocus::Live {
            hide_threaded_events: false,
        })
        // Keeps the SDK's default filter and drops call slot and membership
        // events, which would otherwise show as "updated the room settings";
        // a membership that joins or leaves a call stays. Messages of unknown
        // types stay, to show as unsupported.
        .event_filter(room_event)
        .track_read_marker_and_receipts(TimelineReadReceiptTracking::AllEvents)
        .build()
        .await
        .map_err(crate::tasks::error)
}

/// Whether the live timeline shows `target` as the one around it would. One
/// around a reply in a thread shows its thread alone, so that is for the server.
async fn shows_in_room(live: &Timeline, target: &EventId) -> bool {
    let item = live.item_by_event_id(target).await;
    item.is_some_and(|item| item.content().thread_root().is_none())
}

/// Fails if the server does not have `target` or cannot be reached. To be asked
/// before the first [`build_timeline_around`] it: when loading fails there, the
/// SDK leaves something behind that makes every later try fail as well, until
/// the app starts again (matrix-org/matrix-rust-sdk#7173).
async fn answers(room: &Room, target: &EventId) -> Result<()> {
    room.event_with_context(target, false, uint!(0), None)
        .await
        .map_err(crate::tasks::error)?;
    Ok(())
}

fn room_event(
    event: &matrix_sdk::ruma::events::AnySyncTimelineEvent,
    rules: &matrix_sdk::ruma::room_version_rules::RoomVersionRules,
) -> bool {
    (default_event_filter(event, rules)
        || is_unknown_message_type(event)
        || is_stable_poll_event(event))
        && shows_in_timeline(event)
}

#[test]
fn jumps_keep_custom_messages() {
    let event = serde_json::from_value(serde_json::json!({
        "type":"m.room.message", "event_id":"$a", "sender":"@a:example.org",
        "origin_server_ts":1, "content":{"body":"x", "msgtype":"org.example.custom"}
    }))
    .unwrap();
    assert!(room_event(
        &event,
        &matrix_sdk::ruma::room_version_rules::RoomVersionRules::V11
    ));
}

async fn build_timeline_around(room: &Room, target: OwnedEventId) -> Result<Timeline> {
    room.timeline_builder()
        .with_focus(TimelineFocus::Event {
            target,
            num_context_events: CONTEXT_EVENTS,
            thread_mode: TimelineEventFocusThreadMode::Automatic {
                hide_threaded_events: false,
            },
        })
        .event_filter(room_event)
        .track_read_marker_and_receipts(TimelineReadReceiptTracking::AllEvents)
        .build()
        .await
        .map_err(crate::tasks::error)
}

/// One Matrix request keeps the notification count and the divider on the
/// same event. Only the receipt's visibility depends on the privacy setting.
fn read_receipts(target: OwnedEventId, public: bool) -> Receipts {
    let receipts = Receipts::new().fully_read_marker(target.clone());
    if public {
        receipts.public_read_receipt(target)
    } else {
        receipts.private_read_receipt(target)
    }
}

/// Read receipt and fully-read marker on the latest event, if there is one,
/// which the result says. The SDK skips receipts that would not move forward.
///
/// The timeline shows the replies of threads too, so its receipt is
/// unthreaded (MSC3771): reading the room reads the thread replies in it. The
/// thread watcher counts such a receipt for every thread, see
/// [`crate::threads::ThreadReadState::read_up_to_ms`].
async fn send_read_receipts(timeline: &Timeline, public: bool) -> Result<bool> {
    if let Some(target) = timeline.latest_event_id().await {
        timeline
            .send_multiple_receipts(read_receipts(target, public))
            .await
            .map_err(crate::tasks::error)?;
        Ok(true)
    } else {
        timeline
            .room()
            .set_unread_flag(false)
            .await
            .map_err(crate::tasks::error)?;
        Ok(false)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_slow_room_does_not_hold_up_the_rest_or_change_which_error_is_reported() {
        let ids = ["slow", "other", "ok", "other", "last", "extra"].map(String::from);
        let release = tokio::sync::Notify::new();
        let finished = std::cell::RefCell::new(Vec::new());
        let batch = mark_read_batch(&ids, |id| {
            let release = &release;
            let finished = &finished;
            async move {
                if id == "slow" {
                    release.notified().await;
                }
                finished.borrow_mut().push(id);
                anyhow::ensure!(!matches!(id, "slow" | "other"), "{id}");
                Ok(())
            }
        });
        tokio::pin!(batch);
        assert!(futures_util::poll!(&mut batch).is_pending());
        finished.borrow_mut().sort_unstable();
        assert_eq!(*finished.borrow(), ["extra", "last", "ok", "other"]);
        release.notify_one();
        assert_eq!(batch.await.unwrap_err().to_string(), "slow");
    }

    #[tokio::test]
    async fn bulk_reads_limit_simultaneous_rooms_and_finish_every_request() {
        use std::cell::Cell;

        for count in [0, 1, MARK_READ_CONCURRENCY * 2 + 1] {
            let ids: Vec<_> = (0..count).map(|i| i.to_string()).collect();
            let active = Cell::new(0);
            let peak = Cell::new(0);
            let done = Cell::new(0);
            mark_read_batch(&ids, |_| async {
                active.set(active.get() + 1);
                peak.set(peak.get().max(active.get()));
                tokio::task::yield_now().await;
                active.set(active.get() - 1);
                done.set(done.get() + 1);
                Ok(())
            })
            .await
            .unwrap();
            assert_eq!(peak.get(), count.min(MARK_READ_CONCURRENCY));
            assert_eq!(done.get(), count);
        }
    }

    /// What the server has around `target`: only the message itself.
    fn found(
        room_id: &RoomId,
        target: &EventId,
    ) -> matrix_sdk::test_utils::mocks::RoomContextResponseTemplate {
        use matrix_sdk::deserialized_responses::TimelineEvent;
        use matrix_sdk::ruma::serde::Raw;
        use matrix_sdk::test_utils::mocks::RoomContextResponseTemplate;

        let message = serde_json::json!({
            "event_id": target,
            "room_id": room_id,
            "sender": "@a:example.org",
            "origin_server_ts": 1,
            "type": "m.room.message",
            "content": { "msgtype": "m.text", "body": "found" },
        });
        let message = Raw::new(&message).unwrap().cast_unchecked();
        RoomContextResponseTemplate::new(TimelineEvent::from_plaintext(message))
    }

    #[tokio::test]
    async fn a_jump_that_failed_works_once_the_server_answers() {
        use matrix_sdk::ruma::{event_id, room_id};
        use matrix_sdk::test_utils::mocks::MatrixMockServer;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!r:example.org");
        let room = server.sync_joined_room(&client, room_id).await;
        let target = event_id!("$old");
        let timelines = Timelines::<Timeline>::default();
        // Nothing is set up yet: 404.
        assert!(timelines.build_around(&room, target.into()).await.is_err());

        // Asked once whether it answers, once for the messages, and not again
        // for the second jump to the same one.
        server
            .mock_room_event_context()
            .ok(found(room_id, target))
            .expect(2)
            .mount()
            .await;

        for _ in 0..2 {
            let timeline = timelines.build_around(&room, target.into()).await.unwrap();
            assert!(timeline.item_by_event_id(target).await.is_some());
        }
    }

    /// As a jump into a room that was not open does it.
    #[tokio::test]
    async fn a_room_and_the_messages_around_an_event_load_side_by_side() {
        use matrix_sdk::ruma::{event_id, room_id};
        use matrix_sdk::test_utils::mocks::MatrixMockServer;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!r:example.org");
        server.sync_joined_room(&client, room_id).await;
        let target = event_id!("$old");
        server
            .mock_room_event_context()
            .ok(found(room_id, target))
            .mount()
            .await;

        let room = joined_room(&client, room_id).unwrap();
        let timelines = Timelines::<Timeline>::default();
        let both = async {
            tokio::join!(
                build_timeline(&room),
                timelines.build_around(&room, target.into())
            )
        };
        // Neither may wait for what the other holds.
        let (live, around) = tokio::time::timeout(Duration::from_secs(60), both)
            .await
            .unwrap();
        assert!(live.is_ok());
        assert!(around.unwrap().item_by_event_id(target).await.is_some());
    }

    #[tokio::test]
    async fn a_load_that_nobody_waits_for_any_more_does_not_spoil_the_next() {
        use matrix_sdk::ruma::{event_id, room_id};
        use matrix_sdk::test_utils::mocks::MatrixMockServer;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!r:example.org");
        let room = server.sync_joined_room(&client, room_id).await;
        let target = event_id!("$old");
        server
            .mock_room_event_context()
            .with_delay(Duration::from_millis(300))
            .ok(found(room_id, target))
            .mount()
            .await;
        let timelines = Timelines::<Timeline>::default();
        // The server is known to have it, so this is the SDK's own load.
        timelines.lock().around.insert(target.to_owned());
        let given_up = timelines.build_around(&room, target.into());
        let _ = tokio::time::timeout(Duration::from_millis(100), given_up).await;

        let timeline = timelines.build_around(&room, target.into()).await.unwrap();
        assert!(timeline.item_by_event_id(target).await.is_some());
    }

    #[tokio::test]
    async fn a_message_the_room_has_does_not_wait_for_the_server() {
        use std::future::{pending, ready};

        type Around = Result<&'static str>;
        let offline = || Around::Err(anyhow::anyhow!("offline"));
        let live = |has_event: bool| async move {
            tokio::task::yield_now().await;
            anyhow::Ok(("live", has_event))
        };
        // Neither for an answer nor for hearing that there is none.
        let shown = live_or_around(live(true), pending::<Around>()).await;
        assert_eq!(shown.unwrap(), ("live", None));
        let shown = live_or_around(live(true), ready(offline())).await;
        assert_eq!(shown.unwrap(), ("live", None));

        // Whichever comes first, one that is not there comes from the server.
        let shown = live_or_around(live(false), ready(Ok("around"))).await;
        assert_eq!(shown.unwrap(), ("live", Some("around")));
        let late = async {
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
            Around::Ok("around")
        };
        let shown = live_or_around(live(false), late).await;
        assert_eq!(shown.unwrap(), ("live", Some("around")));
        let shown = live_or_around(live(false), ready(offline())).await;
        assert_eq!(shown.unwrap_err().to_string(), "offline");

        // Without the room there is nothing to show either.
        let failed = ready(Err::<((), bool), _>(anyhow::anyhow!("not joined")));
        let shown = live_or_around(failed, pending::<Around>()).await;
        assert_eq!(shown.unwrap_err().to_string(), "not joined");
    }

    #[tokio::test]
    async fn the_server_is_not_asked_for_a_message_of_a_room_that_is_ready() {
        let asked = std::cell::Cell::new(false);
        let around = async {
            asked.set(true);
            anyhow::Ok("around")
        };
        let live = std::future::ready(anyhow::Ok(("live", true)));
        let shown = live_or_around(live, around).await;
        assert_eq!(shown.unwrap(), ("live", None));
        assert!(!asked.get());
    }

    #[tokio::test]
    async fn a_room_is_opened_at_a_message_it_shows_outside_of_threads() {
        use crate::trust::server_tests::{ROOM, message, sync_room};
        use matrix_sdk::ruma::event_id;
        use matrix_sdk::test_utils::mocks::MatrixMockServer;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let recent = message("$recent:example.org", 1);
        let related = |id: &str, relation: &str| {
            let mut event = message(id, 2);
            event["content"]["m.new_content"] = event["content"].clone();
            event["content"]["m.relates_to"] =
                serde_json::json!({ "rel_type": relation, "event_id": "$recent:example.org" });
            event
        };
        let events = [
            recent,
            related("$reply:example.org", "m.thread"),
            related("$edit:example.org", "m.replace"),
        ];
        sync_room(&server, &client, "1", &events).await;

        let room = joined_room(&client, &RoomId::parse(ROOM).unwrap()).unwrap();
        let live = build_timeline(&room).await.unwrap();
        assert!(shows_in_room(&live, event_id!("$recent:example.org")).await);
        // It is there, but the server shows it in its thread.
        let reply = event_id!("$reply:example.org");
        assert!(live.item_by_event_id(reply).await.is_some());
        assert!(!shows_in_room(&live, reply).await);
        // Part of the message it changes, and one from before the newest ones.
        assert!(!shows_in_room(&live, event_id!("$edit:example.org")).await);
        assert!(!shows_in_room(&live, event_id!("$old:example.org")).await);
    }

    #[test]
    fn unread_and_recent_rooms_are_prepared_first() {
        let room = |id: &str, unread, highlights, recency| RoomSummary {
            id: id.to_owned(),
            unread_notifications: unread,
            unread_highlights: highlights,
            recency,
            ..Default::default()
        };
        let rooms = [
            room("!quiet", 0, 0, None),
            room("!read", 0, 0, Some(90)),
            room("!unread-old", 3, 0, Some(10)),
            room("!unread-new", 1, 0, Some(20)),
            room("!mention", 1, 1, Some(5)),
        ];
        assert_eq!(
            rooms_to_prepare(&rooms, 4),
            ["!mention", "!unread-new", "!unread-old", "!read"]
        );
        assert!(rooms_to_prepare(&[], 4).is_empty());
    }

    #[test]
    fn the_rooms_opened_last_stay_subscribed() {
        let all = |_: &u8| true;
        assert_eq!(rooms_to_keep(&[], &1, all), [1]);
        assert_eq!(rooms_to_keep(&[1, 2], &3, all), [1, 2, 3]);
        // Gone back to: it counts as opened last, and only once.
        assert_eq!(rooms_to_keep(&[1, 2, 3], &1, all), [2, 3, 1]);
        let full: Vec<u8> = (1..=KEPT_ROOMS as u8).collect();
        let next = rooms_to_keep(&full, &100, all);
        assert_eq!(next.len(), KEPT_ROOMS);
        assert_eq!(next.first(), Some(&2));
        assert_eq!(next.last(), Some(&100));
    }

    #[test]
    fn a_room_the_user_left_is_not_kept() {
        let joined = |room: &u8| *room != 2;
        assert_eq!(rooms_to_keep(&[1, 2, 3], &4, joined), [1, 3, 4]);
        // The one opened is subscribed whatever the user is in it.
        assert_eq!(rooms_to_keep(&[1], &2, joined), [1, 2]);
    }

    /// A core with a room in which `$1` and `$2` are unread, as the UI was told.
    async fn two_unread(
        server: &matrix_sdk::test_utils::mocks::MatrixMockServer,
    ) -> (tempfile::TempDir, Core, Room) {
        use serde_json::json;

        let client = server.client_builder().build().await;
        let own = client.user_id().unwrap().to_string();
        let message = |id: &str| {
            json!({
                "type": "m.room.message", "event_id": id, "sender": "@a:example.org",
                "origin_server_ts": 1, "content": {"msgtype": "m.text", "body": "hi"},
            })
        };
        let member = json!({
            "type": "m.room.member", "event_id": "$join", "sender": own, "state_key": own,
            "origin_server_ts": 1, "content": {"membership": "join"},
        });
        let response = json!({"next_batch": "two", "rooms": {"join": {"!r:example.org": {
            "state": {"events": [member]},
            "timeline": {"events": [message("$1"), message("$2")]},
            "unread_notifications": {"notification_count": 2, "highlight_count": 0},
        }}}});
        let _sync = server.mock_sync().ok_json(response).mount_as_scoped().await;
        client.sync_once(Default::default()).await.unwrap();
        let room = joined_room(&client, &RoomId::parse("!r:example.org").unwrap()).unwrap();
        // The client counts after the response.
        tokio::time::timeout(Duration::from_secs(60), async {
            while room.num_unread_notifications() != 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = Core::new(crate::paths::AppPaths::in_dir(dir.path())).unwrap();
        core.emit_room_state(&client).await;
        assert_eq!(unread(&core), 2);
        (dir, core, room)
    }

    /// What the UI was told last.
    fn unread(core: &Core) -> u64 {
        core.known_rooms()[0].unread_notifications
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_room_counts_as_read_before_the_server_knows() {
        use matrix_sdk::ruma::event_id;

        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let (_dir, core, room) = two_unread(&server).await;
        let [first, second, unknown] = std::array::from_fn(|_| core.local_reads().ticket());
        core.count_as_read(&room, first, event_id!("$1").into())
            .await;
        assert_eq!(unread(&core), 1);
        core.count_as_read(&room, second, event_id!("$2").into())
            .await;
        assert_eq!(unread(&core), 0);
        // A list that is loaded meanwhile does not bring the old counts back.
        core.emit_room_state(&room.client()).await;
        assert_eq!(unread(&core), 0);
        core.count_again(&room, second);
        assert_eq!(unread(&core), 2);
        // Nobody can tell how much came after it.
        core.count_as_read(&room, unknown, event_id!("$gone").into())
            .await;
        assert_eq!(unread(&core), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn marking_a_room_read_needs_no_timeline_and_is_undone_if_it_fails() {
        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let (_dir, core, room) = two_unread(&server).await;
        let client = room.client();
        let ids = [room.room_id().to_string()];

        let ticket = core.local_reads().ticket();
        core.count_all_as_read(&client, ticket, &ids);
        assert_eq!(unread(&core), 0);
        // Nothing is set up yet: 404.
        let failed = core.mark_one_read(&client, &ids[0], ticket).await;
        assert!(failed.is_err());
        assert_eq!(unread(&core), 2);

        let receipts = server.mock_send_read_markers().ok().expect(1);
        let _receipts = receipts.mount_as_scoped().await;
        let ticket = core.local_reads().ticket();
        core.count_all_as_read(&client, ticket, &ids);
        core.mark_one_read(&client, &ids[0], ticket).await.unwrap();
        assert_eq!(unread(&core), 0);
        assert_eq!(core.inner.timelines.size(), (0, 0));
        let requests = server.server().received_requests().await.unwrap();
        let sent = (requests.iter().rev())
            .find(|request| request.url.path().ends_with("/read_markers"))
            .unwrap();
        let body: serde_json::Value = sent.body_json().unwrap();
        assert_eq!(body["m.fully_read"], "$2");
    }

    #[test]
    fn a_read_during_a_send_starts_another_batch() {
        let queue = ReadQueue::default();
        let event = |id: &str| EventId::parse(id).unwrap();
        let taken = || queue.take().map(|batch| batch.target);
        assert!(queue.enqueue(event("$one")).0);
        assert!(!queue.enqueue(event("$two")).0);
        assert_eq!(taken(), Some(event("$two")));
        // The previous request is still in flight.
        assert!(queue.enqueue(event("$three")).0);
        assert!(!queue.enqueue(event("$four")).0);
        assert_eq!(taken(), Some(event("$four")));
        assert_eq!(taken(), None);
    }

    #[test]
    fn a_read_sent_for_another_caller_reports_how_it_went() {
        let queue = ReadQueue::default();
        let event = |id: &str| EventId::parse(id).unwrap();
        for result in [Ok(()), Err(anyhow::anyhow!("offline"))] {
            let (_, mut first) = queue.enqueue(event("$one"));
            let (_, mut second) = queue.enqueue(event("$two"));
            // Nobody is done before the request is.
            assert!(second.try_recv().is_err());
            let batch = queue.take().unwrap();
            assert!(second.try_recv().is_err());
            batch.answer(&result);
            let expected: ReadOutcome = result.map_err(|err| err.to_string());
            assert_eq!(first.try_recv().unwrap(), expected);
            assert_eq!(second.try_recv().unwrap(), expected);
        }
    }

    #[test]
    fn the_marker_and_exactly_one_receipt_target_the_seen_event() {
        let target = EventId::parse("$seen").unwrap();
        for public in [true, false] {
            let receipts = read_receipts(target.clone(), public);
            assert_eq!(receipts.fully_read.as_ref(), Some(&target));
            assert_eq!(
                receipts.public_read_receipt.as_ref(),
                public.then_some(&target)
            );
            assert_eq!(
                receipts.private_read_receipt.as_ref(),
                (!public).then_some(&target)
            );
        }
    }

    #[test]
    fn closing_a_room_invalidates_an_open_still_waiting_for_sync() {
        let cache = Timelines::<()>::default();
        let room = RoomId::parse("!slow:example.org").unwrap();
        let first = cache.begin_view(&room);
        cache.close_view(&room);
        assert!(!cache.is_latest_view(&room, first));
        assert!(cache.lock().latest_view.is_empty());
        let reopened = cache.begin_view(&room);
        assert!(!cache.is_latest_view(&room, first));
        assert!(cache.is_latest_view(&room, reopened));
        cache.clear();
        assert!(!cache.is_latest_view(&room, reopened));
    }

    #[test]
    fn a_left_room_is_restored_once_and_not_without_end() {
        let timelines = Timelines::<()>::default();
        let room = RoomId::parse("!long:example.org").unwrap();
        assert_eq!(timelines.take_left(&room), 0);
        timelines.lock().left.insert(room.clone(), 250);
        assert_eq!(timelines.take_left(&room), 250);
        assert_eq!(timelines.take_left(&room), 0);
        timelines.lock().left.insert(room.clone(), 5000);
        assert_eq!(timelines.take_left(&room), MAX_RESTORED_ITEMS);
        timelines.lock().left.insert(room.clone(), 250);
        timelines.clear();
        assert_eq!(timelines.take_left(&room), 0);
    }

    /// Rooms `0..`, the first one used last, with these items and none open.
    fn idle_rooms(items: &[usize]) -> Vec<(usize, Usage)> {
        items
            .iter()
            .enumerate()
            .map(|(room, &items)| {
                let usage = Usage {
                    last_used: 100 - room as u64,
                    open: false,
                    items,
                };
                (room, usage)
            })
            .collect()
    }

    #[test]
    fn rooms_nobody_scrolled_back_in_are_kept_up_to_the_limit() {
        assert!(to_evict(&idle_rooms(&[60; MAX_CACHED_TIMELINES])).is_empty());
        // The ones used least recently go first.
        assert_eq!(to_evict(&idle_rooms(&[60; 10])), [8, 9]);
    }

    #[test]
    fn long_timelines_leave_room_for_fewer_others() {
        // One long timeline costs the older ones, but not the three used last.
        assert_eq!(to_evict(&idle_rooms(&[5000, 60, 60, 60, 60])), [3, 4]);
        assert!(to_evict(&idle_rooms(&[5000, 5000, 5000])).is_empty());
        // One that does not fit is dropped alone.
        assert_eq!(to_evict(&idle_rooms(&[60, 60, 60, 5000, 60])), [3]);
    }

    #[test]
    fn open_rooms_are_never_dropped_and_their_items_do_not_count() {
        let mut rooms = idle_rooms(&[60, 60, 60, 60, 5000]);
        rooms[4].1.open = true;
        assert!(to_evict(&rooms).is_empty());

        let mut rooms = idle_rooms(&[60; 10]);
        for (_, usage) in &mut rooms {
            usage.open = true;
        }
        rooms[0].1.open = false;
        assert_eq!(to_evict(&rooms), [0]);
    }
}
