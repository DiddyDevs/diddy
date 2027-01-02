//! Replies, edits, deletions, reactions and threads: commands on `Core`.
//!
//! A child module of `service` like `timelines`, to reach `Core`'s private
//! internals. The commands act on the room's timeline, or on the open thread's
//! timeline when a `thread_root` is given: a thread's events are not in the
//! room's timeline, so they can only be found through the thread's own.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::reply_relation::{file_answer, text_answer};
use crate::tasks::task::JoinHandle;
use anyhow::{Context, Result, bail};
use futures_util::StreamExt as _;
use matrix_sdk::Room;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::deserialized_responses::TimelineEvent;
use matrix_sdk::room::edit::EditedContent;
use matrix_sdk::room::reply::{EnforceThread, Reply};
use matrix_sdk::room::{IncludeRelations, RelationsOptions};
use matrix_sdk::ruma::api::Direction;
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
use matrix_sdk::ruma::api::client::room::get_room_event;
use matrix_sdk::ruma::events::relation::{RelationType, Thread};
use matrix_sdk::ruma::events::room::message::{
    AddMentions, Relation, ReplyWithinThread, RoomMessageEventContentWithoutRelation,
};
use matrix_sdk::ruma::events::{AnySyncTimelineEvent, MessageLikeEventType, StateEventType};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId, UInt};
use matrix_sdk_ui::timeline::{
    RoomExt as _, Timeline, TimelineEventItemId, TimelineFocus, TimelineItemContent,
    default_event_filter,
};
use serde_json::{Map, Value};
use tracing::{debug, warn};
use web_time::Duration;

use super::{Core, CoreEvent, CoreFuture};
use crate::message_actions::{EventSource, MessageSource, RoomPermissions};
use crate::outgoing::{Outgoing, check_length, text_content};
use crate::private_reply::{PrivateQuote, take_quote};
use crate::quotes::{self, Loaded};
use crate::timeline::{NameCache, TimelineUpdate};
use crate::trust;

/// The thread shown in the side panel. There is one at a time: opening another
/// closes the first.
#[derive(Default)]
pub(super) struct Threads {
    slot: Mutex<Slot<ThreadKey, OpenThread>>,
}

type ThreadKey = (OwnedRoomId, OwnedEventId);

/// What a reaction says besides its key: the name of a custom emoji, for
/// clients that show it in place of the picture or beside it.
fn reaction_extra(shortcode: Option<String>) -> Option<Map<String, Value>> {
    shortcode.map(|shortcode| Map::from_iter([("shortcode".to_owned(), shortcode.into())]))
}

fn thread_key(room_id: &str, root_event_id: &str) -> Result<ThreadKey> {
    Ok((RoomId::parse(room_id)?, EventId::parse(root_event_id)?))
}

fn thread_receipt(event_id: &str, public: bool) -> Result<(ReceiptType, OwnedEventId)> {
    let kind = if public {
        ReceiptType::Read
    } else {
        ReceiptType::ReadPrivate
    };
    Ok((kind, EventId::parse(event_id)?))
}

struct OpenThread {
    timeline: Arc<Timeline>,
    forwarder: JoinHandle<()>,
}

impl Drop for OpenThread {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

/// Holds the one thing that was asked for last. Building it takes a while, and
/// by then the user may have closed it or asked for another one; such a late
/// result is thrown away.
struct Slot<K, T> {
    /// The key asked for last, with the ticket of that request.
    wanted: Option<(K, u64)>,
    /// Set once the wanted thing is ready.
    ready: Option<T>,
    last_ticket: u64,
}

impl<K, T> Default for Slot<K, T> {
    fn default() -> Self {
        Self {
            wanted: None,
            ready: None,
            last_ticket: 0,
        }
    }
}

impl<K: PartialEq, T> Slot<K, T> {
    /// Asks for `key`. Returns the ticket to [`Slot::fill`] it with, and what
    /// was there before, for the caller to drop.
    fn request(&mut self, key: K) -> (u64, Option<T>) {
        self.last_ticket += 1;
        self.wanted = Some((key, self.last_ticket));
        (self.last_ticket, self.ready.take())
    }

    /// Stores the result of `build`, unless the request is outdated.
    fn fill(&mut self, ticket: u64, build: impl FnOnce() -> T) {
        if self.wanted.as_ref().is_some_and(|(_, t)| *t == ticket) {
            self.ready = Some(build());
        }
    }

    fn get(&self, key: &K) -> Option<&T> {
        let (wanted, _) = self.wanted.as_ref()?;
        self.ready.as_ref().filter(|_| wanted == key)
    }

    /// Forgets `key` if it is the one asked for last.
    fn close_if(&mut self, key: &K) -> Option<T> {
        if self.wanted.as_ref().is_some_and(|(k, _)| k == key) {
            self.close()
        } else {
            None
        }
    }

    fn close(&mut self) -> Option<T> {
        self.wanted = None;
        self.ready.take()
    }
}

impl Threads {
    fn lock(&self) -> MutexGuard<'_, Slot<ThreadKey, OpenThread>> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, key: &ThreadKey) -> Option<Arc<Timeline>> {
        self.lock().get(key).map(|open| open.timeline.clone())
    }

    /// Closes whatever thread is open.
    pub(super) fn close(&self) {
        let closed = self.lock().close();
        drop(closed);
    }
}

/// How long the server has to hand out a message in [`look_up`], twice.
const LOOK_UP_TIMEOUT: Duration = Duration::from_secs(10);

/// Makes sure that the message an answer or an edit is about can be had. The SDK asks for it while
/// it builds the event, and goes on for minutes if the server is down. Until then what was written
/// is nowhere to be seen: not in the composer any more and not in the timeline yet.
pub(crate) async fn look_up(room: &Room, event_id: &EventId) -> Result<TimelineEvent> {
    let config = RequestConfig::new().retry_limit(2).timeout(LOOK_UP_TIMEOUT);
    room.load_or_fetch_event(event_id, Some(config))
        .await
        .map_err(crate::tasks::error)
}

/// What a file for `timeline` says about another message: it answers
/// `in_reply_to`, or in the thread `thread_root` comes after its last message.
pub(crate) async fn file_reply(
    timeline: &Timeline,
    thread_root: Option<&str>,
    in_reply_to: Option<&EventId>,
) -> Result<Option<Reply>> {
    if let Some(event_id) = in_reply_to {
        let answered = look_up(timeline.room(), event_id).await?;
        return file_answer(answered.raw(), thread_root.is_some()).map(Some);
    }
    let Some(root) = thread_root else {
        return Ok(None);
    };
    // After a sticker the SDK would not find the thread, see `reply_relation`.
    let last = last_message(timeline, |content| !content.is_sticker()).await;
    Ok(Some(Reply {
        event_id: last.map_or_else(|| EventId::parse(root), Ok)?,
        enforce_thread: EnforceThread::Threaded(ReplyWithinThread::No),
        add_mentions: AddMentions::No,
    }))
}

/// The last message on the server that is `wanted`.
async fn last_message(
    timeline: &Timeline,
    wanted: impl Fn(&TimelineItemContent) -> bool,
) -> Option<OwnedEventId> {
    let items = timeline.items().await;
    items.iter().rev().find_map(|item| {
        let event = item.as_event().filter(|event| wanted(event.content()))?;
        event.event_id().map(ToOwned::to_owned)
    })
}

/// The quote of a private reply that `event` carries, see
/// [`crate::private_reply`].
fn quote_of_content(event: &Raw<AnySyncTimelineEvent>) -> Option<PrivateQuote> {
    let content = event.get_field::<serde_json::Value>("content").ok()??;
    let field = |name: &str| content.get(name)?.as_str();
    let html =
        field("formatted_body").filter(|_| field("format") == Some("org.matrix.custom.html"));
    take_quote(field("body")?, html).map(|(quote, ..)| quote)
}

fn without_relation(message: Outgoing) -> RoomMessageEventContentWithoutRelation {
    text_content(message).into()
}

impl Core {
    /// The room's timeline, or the open thread's if `thread_root` is set.
    pub(crate) async fn scoped_timeline(
        &self,
        room_id: &str,
        thread_root: Option<&str>,
    ) -> Result<Arc<Timeline>> {
        match thread_root {
            None => Ok(self.timeline_for(&RoomId::parse(room_id)?).await?.0),
            Some(root) => self
                .inner
                .threads
                .get(&thread_key(room_id, root)?)
                .context("the thread is not open"),
        }
    }

    /// Sends `message` as a reply to `in_reply_to`. In a thread the reply
    /// stays in the thread.
    pub fn send_reply(
        &self,
        room_id: String,
        thread_root: Option<String>,
        in_reply_to: String,
        mut message: Outgoing,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.link_rooms(&mut message.mentions).await;
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let in_reply_to = EventId::parse(&in_reply_to)?;
            let room = timeline.room();
            let answered = look_up(room, &in_reply_to).await?;
            let content = text_answer(
                without_relation(message),
                answered.raw(),
                room.own_user_id(),
                timeline.is_threaded(),
            )?;
            check_length(&content, 1, room)?;
            timeline
                .send(content.into())
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Replaces the text of one of our own messages.
    pub fn edit_message(
        &self,
        room_id: String,
        thread_root: Option<String>,
        event_id: String,
        mut message: Outgoing,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.link_rooms(&mut message.mentions).await;
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let event_id = EventId::parse(&event_id)?;
            let original = look_up(timeline.room(), &event_id).await?;
            // The new text keeps the quote of a private reply.
            message.quote = quote_of_content(original.raw());
            let id = TimelineEventItemId::EventId(event_id);
            let content = without_relation(message);
            // The event of an edit holds the new text twice.
            check_length(&content, 2, timeline.room())?;
            timeline
                .edit(&id, EditedContent::RoomMessage(content))
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Deletes a message for everyone. The reason is optional and visible to
    /// the room's moderators.
    pub fn redact_message(
        &self,
        room_id: String,
        thread_root: Option<String>,
        event_id: String,
        reason: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let id = TimelineEventItemId::EventId(EventId::parse(&event_id)?);
            let reason = reason.filter(|reason| !reason.trim().is_empty());
            timeline
                .redact(&id, reason.as_deref())
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Adds our reaction to a message, or removes it if it is already there.
    /// Resolves to `true` if it was added. A custom emoji is the `mxc://` URI
    /// of its picture as the `key`, and its name as the `shortcode`.
    pub fn toggle_reaction(
        &self,
        room_id: String,
        thread_root: Option<String>,
        event_id: String,
        key: String,
        shortcode: Option<String>,
    ) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let id = TimelineEventItemId::EventId(EventId::parse(&event_id)?);
            timeline
                .toggle_reaction_with_extra_content(&id, &key, reaction_extra(shortcode))
                .await
                .map_err(crate::tasks::error)
        })
    }

    pub fn message_source(
        &self,
        room_id: String,
        thread_root: Option<String>,
        event_id: String,
    ) -> CoreFuture<Option<MessageSource>> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let id = EventId::parse(&event_id)?;
            let Some(item) = timeline.item_by_event_id(&id).await else {
                return Ok(None);
            };
            let Some(decrypted) = item.original_json().map(|raw| raw.json().get().to_owned())
            else {
                return Ok(None);
            };
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            let original = if item.encryption_info().is_some() {
                server_json(&room, &id).await
            } else {
                None
            };
            let edits = edit_sources(&room, &id).await;
            Ok(Some(MessageSource {
                main: EventSource {
                    decrypted,
                    original,
                },
                edits,
            }))
        })
    }

    pub fn report_message(
        &self,
        room_id: String,
        event_id: String,
        reason: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            room.report_content(
                EventId::parse(&event_id)?,
                Some(crate::message_actions::report_reason(&reason)),
            )
            .await
            .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// What we may do in the room, to decide which message actions to offer.
    pub fn room_permissions(&self, room_id: String) -> CoreFuture<RoomPermissions> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            let room_cache = core.inner.timelines.room_cache(room.room_id());
            if let Some(cached) = room_cache.as_ref().and_then(|cache| {
                cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .permissions
            }) {
                return Ok(cached);
            }
            let permissions = permissions_in(&room).await;
            if let Some(cache) = &room_cache {
                cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .permissions = Some(permissions);
            }
            Ok(permissions)
        })
    }

    /// Pins a message (`pin`) or unpins it by sending an updated
    /// `m.room.pinned_events`. The pins after that come as [`CoreEvent::Pins`].
    pub fn set_pinned(&self, room_id: String, event_id: String, pin: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room = super::membership::find_room(&core.client().await?, &room_id)?;
            let pins = core.inner.timelines.pins(room.room_id());
            core.change_pins(&room, &pins, &EventId::parse(&event_id)?, pin)
                .await
        })
    }

    /// Starts streaming a thread as [`CoreEvent::Thread`]: a snapshot, then
    /// diffs. Replaces the thread that was open before. Older replies come
    /// with [`Core::paginate_thread`].
    pub fn open_thread(&self, room_id: String, root_event_id: String) -> CoreFuture<()> {
        // Registered here and not in the task, so that opening and closing take
        // effect in the order they were called.
        let request = thread_key(&room_id, &root_event_id).map(|key| {
            let (ticket, previous) = self.inner.threads.lock().request(key.clone());
            (key, ticket, previous)
        });
        let core = self.clone();
        self.run(async move {
            let ((room_id, root), ticket, previous) = request?;
            drop(previous);
            let (main, room) = core.timeline_for(&room_id).await?;
            let timeline = Arc::new(
                room.timeline_builder()
                    .with_focus(TimelineFocus::Thread {
                        thread_id: root.clone(),
                    })
                    .event_filter(|event, rules| {
                        default_event_filter(event, rules)
                            || crate::timeline::is_unknown_message_type(event)
                            || crate::timeline::is_stable_poll_event(event)
                    })
                    .build()
                    .await
                    .map_err(crate::tasks::error)?,
            );
            // The lock is held while the forwarder starts, so the thread is
            // there by the time the UI reacts to the first snapshot.
            core.inner.threads.lock().fill(ticket, || OpenThread {
                forwarder: core.spawn(core.clone().forward_thread(
                    room_id,
                    root,
                    timeline.clone(),
                    NameCache::for_part(room.clone(), &main),
                    room,
                )),
                timeline,
            });
            Ok(())
        })
    }

    /// Stops the stream of [`Core::open_thread`].
    pub fn close_thread(&self, room_id: String, root_event_id: String) -> CoreFuture<()> {
        let closed = thread_key(&room_id, &root_event_id)
            .map(|key| self.inner.threads.lock().close_if(&key));
        // The timeline is dropped on the runtime, not on the caller's thread.
        self.run(async move {
            closed?;
            Ok(())
        })
    }

    /// The thread timeline supplies the thread_id. Its tail may already be
    /// ahead of the reply the panel displayed when it requested the receipt.
    pub fn mark_thread_read(
        &self,
        room_id: String,
        root_event_id: String,
        event_id: String,
        timestamp_ms: u64,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core.scoped_timeline(&room_id, Some(&root_event_id)).await?;
            let public = core.inner.public_receipts.load(Ordering::Relaxed);
            let (kind, target) = thread_receipt(&event_id, public)?;
            timeline
                .send_single_receipt(kind, target)
                .await
                .map_err(crate::tasks::error)?;
            core.thread_marked_read(&room_id, &root_event_id, timestamp_ms);
            Ok(())
        })
    }

    /// Loads older replies of the open thread. Resolves to `true` once the
    /// start of the thread is reached.
    pub fn paginate_thread(
        &self,
        room_id: String,
        root_event_id: String,
        count: u16,
    ) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let timeline = core.scoped_timeline(&room_id, Some(&root_event_id)).await?;
            let loaded = timeline.paginate_backwards(count).await;
            // Also after an error: some pages may have come before it.
            core.thread_paginated(&room_id);
            loaded.map_err(crate::tasks::error)
        })
    }

    /// Sends `message` into the open thread.
    pub fn send_in_thread(
        &self,
        room_id: String,
        root_event_id: String,
        mut message: Outgoing,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.link_rooms(&mut message.mentions).await;
            let timeline = core.scoped_timeline(&room_id, Some(&root_event_id)).await?;
            if !timeline.is_threaded() {
                bail!("not a thread timeline");
            }
            // For clients without threads it answers the last message.
            let root = EventId::parse(&root_event_id)?;
            let last = last_message(&timeline, |_| true).await;
            let last = last.unwrap_or_else(|| root.clone());
            let mut content = text_content(message);
            content.relates_to = Some(Relation::Thread(Thread::plain(root, last)));
            check_length(&content, 1, timeline.room())?;
            timeline
                .send(content.into())
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    async fn forward_thread(
        self,
        room_id: OwnedRoomId,
        root: OwnedEventId,
        timeline: Arc<Timeline>,
        mut names: NameCache,
        room: Room,
    ) {
        let (mut items, stream) = timeline.subscribe().await;
        // Before the first look at the marks, or a change in between is lost.
        let mut trust_changes = std::pin::pin!(trust::refresh::changes(&room.client()).await);
        let (on_loaded, loaded) = async_channel::unbounded();
        let mut deleted = names.deleted_originals();
        let mut retention = self.watch_retention(room).await;
        let mut connected = self.inner.connected.subscribe();
        let snapshot = names.map_items(items.iter()).await;
        self.load_originals(&mut names, &on_loaded);
        let (room, root) = (room_id.to_string(), root.to_string());
        let hide_after = *retention.borrow_and_update();
        for update in [
            TimelineUpdate::Retention(hide_after),
            TimelineUpdate::Snapshot {
                items: snapshot,
                around: false,
                read_up_to: None,
            },
        ] {
            self.emit(CoreEvent::Thread {
                room_id: room.clone(),
                root_event_id: root.clone(),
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
                    TimelineUpdate::Diffs(diffs)
                }
                Some(changed) = trust_changes.next() => {
                    let diffs = names.refresh_marks(&items, &changed).await;
                    if diffs.is_empty() {
                        continue;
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
            self.emit(CoreEvent::Thread {
                room_id: room.clone(),
                root_event_id: root.clone(),
                update,
            });
        }
        debug!(%room, %root, "thread stream ended");
    }

    /// Loads the messages that replies quote and that their timeline does not
    /// have; `loaded` hears of each. Concurrency is bounded so opening a
    /// reply-heavy room does not flood the homeserver.
    pub(super) fn load_originals(
        &self,
        names: &mut NameCache,
        loaded: &async_channel::Sender<OwnedEventId>,
    ) {
        let (wanted, originals) = names.take_wanted_originals();
        if wanted.is_empty() {
            return;
        }
        let room = names.room().clone();
        let semaphore = self.inner.reply_fetches.clone();
        let loaded = loaded.clone();
        let connected = self.inner.connected.subscribe();
        self.spawn(async move {
            futures_util::stream::iter(wanted)
                .for_each_concurrent(4, |id| {
                    let (room, originals) = (room.clone(), originals.clone());
                    let (semaphore, loaded) = (semaphore.clone(), loaded.clone());
                    let mut connected = connected.clone();
                    async move {
                        let Ok(_permit) = semaphore.acquire_owned().await else {
                            return;
                        };
                        let original = loop {
                            connected.mark_unchanged();
                            let original = quotes::load(&room, &id).await;
                            // Over a connection that was lost, while there is a new one already.
                            let again = matches!(original, Loaded::Failed)
                                && connected.has_changed().unwrap_or(false);
                            if !again {
                                break original;
                            }
                        };
                        originals.add(id.clone(), original);
                        let _ = loaded.try_send(id);
                    }
                })
                .await;
        });
    }
}

/// What the power levels of `room` allow us. Like the composer, a room without
/// any is taken for one with the defaults, where everybody may write.
async fn permissions_in(room: &Room) -> RoomPermissions {
    let me = room.own_user_id();
    let levels = room.power_levels_or_default().await;
    let can_send = |kind| levels.user_can_send_message(me, kind);
    RoomPermissions {
        can_redact_own: levels.user_can_redact_own_event(me),
        can_redact_other: levels.user_can_redact_event_of_other(me),
        can_send_message: can_send(MessageLikeEventType::RoomMessage),
        can_react: can_send(MessageLikeEventType::Reaction),
        // Polls have a type from before they were in the specification, which
        // most still use. Rooms that say anything about them say the same twice.
        can_vote: can_send(MessageLikeEventType::UnstablePollResponse)
            && can_send(MessageLikeEventType::PollResponse),
        can_end_poll: can_send(MessageLikeEventType::UnstablePollEnd)
            && can_send(MessageLikeEventType::PollEnd),
        can_notify_room: levels.user_can_trigger_room_notification(me),
        can_pin: levels.user_can_send_state(me, StateEventType::RoomPinnedEvents),
    }
}

/// The event as the server holds it: still encrypted for an encrypted event.
async fn server_json(room: &Room, event_id: &EventId) -> Option<String> {
    let request = get_room_event::v3::Request::new(room.room_id().to_owned(), event_id.to_owned());
    match room.client().send(request).await {
        Ok(response) => Some(response.event.json().get().to_owned()),
        Err(err) => {
            warn!("fetching the original of {event_id} failed: {err}");
            None
        }
    }
}

/// The edits of a message, oldest first, for "View Source". Errors leave the
/// list empty: the message itself is still worth showing.
async fn edit_sources(room: &Room, event_id: &EventId) -> Vec<EventSource> {
    let options = RelationsOptions {
        dir: Direction::Forward,
        limit: Some(UInt::from(50u32)),
        include_relations: IncludeRelations::RelationsOfType(RelationType::Replacement),
        ..Default::default()
    };
    let relations = match room.relations(event_id.to_owned(), options).await {
        Ok(relations) => relations,
        Err(err) => {
            warn!("fetching the edits of {event_id} failed: {err}");
            return Vec::new();
        }
    };
    let mut edits = Vec::with_capacity(relations.chunk.len());
    for edit in relations.chunk {
        let original = match (edit.encryption_info(), edit.event_id()) {
            (Some(_), Some(id)) => server_json(room, id).await,
            _ => None,
        };
        edits.push(EventSource {
            decrypted: edit.raw().json().get().to_owned(),
            original,
        });
    }
    edits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_thread_receipts_target_the_displayed_reply() {
        for (public, expected) in [(true, ReceiptType::Read), (false, ReceiptType::ReadPrivate)] {
            let (kind, target) = thread_receipt("$displayed", public).unwrap();
            assert_eq!(kind, expected);
            assert_eq!(target.as_str(), "$displayed");
        }
    }

    #[test]
    fn an_edit_finds_the_quote_of_a_private_reply() {
        let quote = PrivateQuote {
            room_id: "!r:x".into(),
            event_id: "$e".into(),
            sender_id: "@a:x".into(),
            sender: "Anna".into(),
            snippet: "their words".into(),
            via: vec!["x".into()],
        };
        let message = Outgoing {
            quote: Some(quote.clone()),
            ..Outgoing::from("mine".to_owned())
        };
        let raw = |content: serde_json::Value| {
            serde_json::from_value::<Raw<AnySyncTimelineEvent>>(
                serde_json::json!({ "type": "m.room.message", "content": content }),
            )
            .unwrap()
        };
        let content = serde_json::to_value(text_content(message)).unwrap();
        assert_eq!(quote_of_content(&raw(content)), Some(quote));
        let plain = serde_json::json!({ "msgtype": "m.text", "body": "mine" });
        assert_eq!(quote_of_content(&raw(plain)), None);
    }

    #[test]
    fn slot_keeps_the_latest_request() {
        let mut slot = Slot::default();
        let (first, _) = slot.request("a");
        let (second, _) = slot.request("b");
        slot.fill(second, || 2);
        // The older request finishes late and must not replace the newer one.
        slot.fill(first, || 1);
        assert_eq!(slot.get(&"b"), Some(&2));
        assert_eq!(slot.get(&"a"), None);
    }

    #[test]
    fn slot_ignores_a_result_that_was_closed_meanwhile() {
        let mut slot = Slot::default();
        let (ticket, _) = slot.request("a");
        assert_eq!(slot.close_if(&"a"), None);
        slot.fill(ticket, || 1);
        assert_eq!(slot.get(&"a"), None);
    }

    #[test]
    fn closing_another_key_changes_nothing() {
        let mut slot = Slot::default();
        let (ticket, _) = slot.request("b");
        slot.fill(ticket, || 2);
        assert_eq!(slot.close_if(&"a"), None);
        assert_eq!(slot.get(&"b"), Some(&2));
        assert_eq!(slot.close_if(&"b"), Some(2));
    }

    #[test]
    fn a_new_request_hands_back_the_old_value() {
        let mut slot = Slot::default();
        let (ticket, previous) = slot.request("a");
        assert_eq!(previous, None);
        slot.fill(ticket, || 1);
        assert_eq!(slot.request("b").1, Some(1));
        assert_eq!(slot.get(&"b"), None);
    }

    /// A room that says nothing about rights lets everybody write, and one for
    /// announcements may still let everybody react.
    #[tokio::test]
    async fn what_a_room_accepts_follows_its_power_levels() {
        use crate::trust::server_tests::{ROOM, sync_room};

        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let state = |kind: &str, content: serde_json::Value| {
            serde_json::json!({
                "type": kind,
                "state_key": "",
                "event_id": format!("${kind}"),
                "sender": "@alice:example.org",
                "origin_server_ts": 1,
                "content": content,
            })
        };
        let created = state("m.room.create", serde_json::json!({ "room_version": "10" }));
        sync_room(&server, &client, "1", &[created]).await;
        let room = client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap();
        let open = permissions_in(&room).await;
        assert!(open.can_send_message && open.can_react && open.can_vote && open.can_end_poll);
        assert!(!open.can_redact_other && !open.can_pin);

        let levels = serde_json::json!({ "events_default": 50, "events": { "m.reaction": 0 } });
        let levels = state("m.room.power_levels", levels);
        sync_room(&server, &client, "2", &[levels]).await;
        let news = permissions_in(&room).await;
        assert!(!news.can_send_message && !news.can_vote && !news.can_end_poll);
        assert!(news.can_react);
    }

    #[test]
    fn a_reaction_with_a_custom_emoji_says_its_name() {
        assert_eq!(reaction_extra(None), None);
        assert_eq!(
            reaction_extra(Some("party".to_owned())).map(Value::Object),
            Some(serde_json::json!({ "shortcode": "party" }))
        );
    }
}
