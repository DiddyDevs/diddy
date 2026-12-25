//! The messages that others quote and that their timeline does not have.
//!
//! `Timeline::fetch_details_for_event` loads them too, but keeps only what a
//! message says and not how it was encrypted. Asking a second time for that
//! would let a server answer differently, so the quote and its mark are taken
//! from one answer.
//!
//! The SDK does not know about these, so it cannot empty the quote of one that
//! gets deleted. [`Originals`] watches for that itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use matrix_sdk::Room;
use matrix_sdk::event_handler::EventHandlerDropGuard;
use matrix_sdk::ruma::events::room::redaction::OriginalSyncRoomRedactionEvent;
use matrix_sdk::ruma::{EventId, MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedUserId};
use matrix_sdk_ui::timeline::{
    EmbeddedEvent, TimelineDetails, TimelineEventItemId, TimelineItemContent,
};
use tokio::sync::broadcast;
use tracing::warn;

use crate::trust;

#[derive(Clone, Debug)]
pub(crate) struct Original {
    pub(crate) event: EmbeddedEvent,
    pub(crate) trust: trust::Known,
}

/// What was loaded for one timeline; `None` for what cannot be shown. It is
/// kept as long as the timeline is, for when its room is opened again.
#[derive(Clone, Default)]
pub(crate) struct Originals(Arc<Store>);

struct Store {
    loaded: Mutex<HashMap<OwnedEventId, Option<Original>>>,
    deleted: broadcast::Sender<OwnedEventId>,
    watch: OnceLock<EventHandlerDropGuard>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            loaded: Mutex::default(),
            deleted: broadcast::channel(64).0,
            watch: OnceLock::new(),
        }
    }
}

impl Originals {
    fn loaded(&self) -> MutexGuard<'_, HashMap<OwnedEventId, Option<Original>>> {
        self.0.loaded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` if `id` was neither loaded nor deleted.
    pub(crate) fn get(&self, id: &EventId) -> Option<Option<Original>> {
        self.loaded().get(id).cloned()
    }

    /// Takes down what was loaded. A message that was deleted meanwhile stays
    /// deleted, whatever a slow load brings.
    pub(crate) fn add(&self, id: OwnedEventId, original: Option<Original>) {
        self.loaded().entry(id).or_insert(original);
    }

    /// The messages that get deleted from now on. Draw their quotes again.
    pub(crate) fn deletions(&self) -> broadcast::Receiver<OwnedEventId> {
        self.0.deleted.subscribe()
    }

    /// Empties the quotes of what gets deleted in `room`, for as long as these
    /// originals are kept. Call before loading the first one.
    pub(crate) fn watch(&self, room: &Room) {
        self.0.watch.get_or_init(|| {
            let client = room.client();
            let store = Arc::downgrade(&self.0);
            let handler = client.add_room_event_handler(
                room.room_id(),
                move |event: OriginalSyncRoomRedactionEvent| {
                    let store = store.upgrade().map(Originals);
                    async move {
                        let id = event.redacts.or(event.content.redacts);
                        if let (Some(originals), Some(id)) = (store, id) {
                            originals.loaded().insert(id.clone(), None);
                            // An error means no timeline is open.
                            let _ = originals.0.deleted.send(id);
                        }
                    }
                },
            );
            client.event_handler_drop_guard(handler)
        });
    }
}

/// Loads a message from the local cache if it is there, else from the server.
pub(crate) async fn load(room: &Room, id: &EventId) -> Option<Original> {
    let event = room
        .load_or_fetch_event(id, None)
        .await
        .inspect_err(|err| warn!(%id, "loading the quoted message failed: {err:#}"))
        .ok()?;
    let sender: OwnedUserId = event.raw().get_field("sender").ok()??;
    let timestamp: MilliSecondsSinceUnixEpoch =
        event.raw().get_field("origin_server_ts").ok()??;
    let trust = trust::known(room, &event).await;
    let content = TimelineItemContent::from_event(room, event).await?;
    Some(Original {
        event: EmbeddedEvent {
            content,
            sender,
            // The name and the avatar come from the member cache.
            sender_profile: TimelineDetails::Unavailable,
            timestamp,
            identifier: TimelineEventItemId::EventId(id.to_owned()),
        },
        trust,
    })
}
