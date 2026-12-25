//! The messages that others quote and that their timeline does not have.
//!
//! `Timeline::fetch_details_for_event` loads them too, but keeps only what a
//! message says and not how it was encrypted. Asking a second time for that
//! would let a server answer differently, so the quote and its mark are taken
//! from one answer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use matrix_sdk::Room;
use matrix_sdk::ruma::{EventId, MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedUserId};
use matrix_sdk_ui::timeline::{
    EmbeddedEvent, TimelineDetails, TimelineEventItemId, TimelineItemContent,
};
use tracing::warn;

use crate::trust;

#[derive(Clone, Debug)]
pub(crate) struct Original {
    pub(crate) event: EmbeddedEvent,
    pub(crate) trust: trust::Known,
}

/// What was loaded for one timeline; `None` for what cannot be shown. It is
/// kept as long as the timeline is, for when its room is opened again.
pub(crate) type Originals = Arc<Mutex<HashMap<OwnedEventId, Option<Original>>>>;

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
