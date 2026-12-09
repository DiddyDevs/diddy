//! Replies, edits, deletions, reactions and threads: commands on `Core`.
//!
//! A child module of `service` like `timelines`, to reach `Core`'s private
//! internals. The commands act on the room's timeline, or on the open thread's
//! timeline when a `thread_root` is given: a thread's events are not in the
//! room's timeline, so they can only be found through the thread's own.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Context, Result, bail};
use futures_util::StreamExt as _;
use matrix_sdk::Room;
use matrix_sdk::room::edit::EditedContent;
use matrix_sdk::ruma::events::room::message::{
    RoomMessageEventContent, RoomMessageEventContentWithoutRelation,
};
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, RoomId};
use matrix_sdk_ui::timeline::{RoomExt as _, Timeline, TimelineEventItemId, TimelineFocus};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use super::{Core, CoreEvent, CoreFuture};
use crate::message_actions::RoomPermissions;
use crate::timeline::{NameCache, TimelineUpdate};

/// The thread shown in the side panel. There is one at a time: opening another
/// closes the first.
#[derive(Default)]
pub(super) struct Threads {
    open: Mutex<Option<OpenThread>>,
}

struct OpenThread {
    room_id: OwnedRoomId,
    root: OwnedEventId,
    timeline: Arc<Timeline>,
    forwarder: JoinHandle<()>,
}

impl Drop for OpenThread {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

impl Threads {
    fn lock(&self) -> MutexGuard<'_, Option<OpenThread>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, room_id: &RoomId, root: &EventId) -> Option<Arc<Timeline>> {
        self.lock()
            .as_ref()
            .filter(|open| open.room_id == room_id && open.root == root)
            .map(|open| open.timeline.clone())
    }

    fn replace(&self, thread: OpenThread) {
        *self.lock() = Some(thread);
    }

    fn close_if(&self, room_id: &RoomId, root: &EventId) {
        let mut open = self.lock();
        if open
            .as_ref()
            .is_some_and(|open| open.room_id == room_id && open.root == root)
        {
            *open = None;
        }
    }

    /// Closes whatever thread is open.
    pub(super) fn close(&self) {
        *self.lock() = None;
    }
}

fn markdown(body: String) -> RoomMessageEventContentWithoutRelation {
    RoomMessageEventContentWithoutRelation::text_markdown(body)
}

impl Core {
    /// The room's timeline, or the open thread's if `thread_root` is set.
    async fn scoped_timeline(
        &self,
        room_id: &str,
        thread_root: Option<&str>,
    ) -> Result<Arc<Timeline>> {
        let room_id = RoomId::parse(room_id)?;
        match thread_root {
            None => Ok(self.timeline_for(&room_id).await?.0),
            Some(root) => self
                .inner
                .threads
                .get(&room_id, &EventId::parse(root)?)
                .context("the thread is not open"),
        }
    }

    /// Sends `body` (Markdown) as a reply to `in_reply_to`. In a thread the
    /// reply stays in the thread.
    pub fn send_reply(
        &self,
        room_id: String,
        thread_root: Option<String>,
        in_reply_to: String,
        body: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            timeline
                .send_reply(markdown(body), EventId::parse(&in_reply_to)?)
                .await?;
            Ok(())
        })
    }

    /// Replaces the text of one of our own messages.
    pub fn edit_message(
        &self,
        room_id: String,
        thread_root: Option<String>,
        event_id: String,
        body: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let id = TimelineEventItemId::EventId(EventId::parse(&event_id)?);
            timeline
                .edit(&id, EditedContent::RoomMessage(markdown(body)))
                .await?;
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
            timeline.redact(&id, reason.as_deref()).await?;
            Ok(())
        })
    }

    /// Adds our reaction to a message, or removes it if it is already there.
    /// Resolves to `true` if it was added.
    pub fn toggle_reaction(
        &self,
        room_id: String,
        thread_root: Option<String>,
        event_id: String,
        key: String,
    ) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let id = TimelineEventItemId::EventId(EventId::parse(&event_id)?);
            Ok(timeline.toggle_reaction(&id, &key).await?)
        })
    }

    /// What we may do in the room, to decide which message actions to offer.
    pub fn room_permissions(&self, room_id: String) -> CoreFuture<RoomPermissions> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            let me = room.own_user_id();
            let levels = room.power_levels().await?;
            Ok(RoomPermissions {
                can_redact_own: levels.user_can_redact_own_event(me),
                can_redact_other: levels.user_can_redact_event_of_other(me),
                can_send_message: levels.user_can_send_message(
                    me,
                    matrix_sdk::ruma::events::MessageLikeEventType::RoomMessage,
                ),
            })
        })
    }

    /// Starts streaming a thread as [`CoreEvent::Thread`]: a snapshot, then
    /// diffs. Replaces the thread that was open before. Older replies come
    /// with [`Core::paginate_thread`].
    pub fn open_thread(&self, room_id: String, root_event_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            let root = EventId::parse(&root_event_id)?;
            let (_, room) = core.timeline_for(&room_id).await?;
            let timeline = Arc::new(
                room.timeline_builder()
                    .with_focus(TimelineFocus::Thread {
                        thread_id: root.clone(),
                    })
                    .build()
                    .await?,
            );
            let forwarder = core.spawn(core.clone().forward_thread(
                room_id.clone(),
                root.clone(),
                timeline.clone(),
                room,
            ));
            core.inner.threads.replace(OpenThread {
                room_id,
                root,
                timeline,
                forwarder,
            });
            Ok(())
        })
    }

    /// Stops the stream of [`Core::open_thread`].
    pub fn close_thread(&self, room_id: String, root_event_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.inner
                .threads
                .close_if(&RoomId::parse(&room_id)?, &EventId::parse(&root_event_id)?);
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
            let timeline = core
                .scoped_timeline(&room_id, Some(&root_event_id))
                .await?;
            Ok(timeline.paginate_backwards(count).await?)
        })
    }

    /// Sends `body` (Markdown) into the open thread.
    pub fn send_in_thread(
        &self,
        room_id: String,
        root_event_id: String,
        body: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, Some(&root_event_id))
                .await?;
            if !timeline.is_threaded() {
                bail!("not a thread timeline");
            }
            // A threaded timeline adds the thread relation itself.
            timeline
                .send(RoomMessageEventContent::text_markdown(body).into())
                .await?;
            Ok(())
        })
    }

    async fn forward_thread(
        self,
        room_id: OwnedRoomId,
        root: OwnedEventId,
        timeline: Arc<Timeline>,
        room: Room,
    ) {
        let (items, stream) = timeline.subscribe().await;
        let mut names = NameCache::new(room);
        let snapshot = names.map_items(items.iter()).await;
        self.fetch_reply_details(&timeline, &mut names);
        let (room, root) = (room_id.to_string(), root.to_string());
        self.emit(CoreEvent::Thread {
            room_id: room.clone(),
            root_event_id: root.clone(),
            update: TimelineUpdate::Snapshot(snapshot),
        });
        let mut stream = Box::pin(stream);
        while let Some(diffs) = stream.next().await {
            let diffs = names.map_diffs(diffs).await;
            self.fetch_reply_details(&timeline, &mut names);
            self.emit(CoreEvent::Thread {
                room_id: room.clone(),
                root_event_id: root.clone(),
                update: TimelineUpdate::Diffs(diffs),
            });
        }
        debug!(%room, %root, "thread stream ended");
    }

    /// Asks the SDK for the messages that replies in `timeline` quote and that
    /// it has not loaded; they arrive as ordinary item updates.
    pub(super) fn fetch_reply_details(&self, timeline: &Arc<Timeline>, names: &mut NameCache) {
        for event_id in names.take_wanted_replies() {
            let timeline = timeline.clone();
            self.spawn(async move {
                if let Err(err) = timeline.fetch_details_for_event(&event_id).await {
                    warn!(%event_id, "loading the quoted message failed: {err:#}");
                }
            });
        }
    }
}
