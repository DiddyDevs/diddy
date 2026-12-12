//! Reads what the timeline shows next to a sender's name: see [`crate::senders`].

use anyhow::Context;
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::{Room, RoomMemberships};
use serde_json::Value;

use super::members::MemberUpdates;
use super::{Core, CoreEvent, CoreFuture};
use crate::senders::{BOT_COMMANDS_EVENT, BOT_EVENT, RoomSenders, bots, creators, via_servers};

/// All state events of one type as JSON, empty if there are none.
pub(super) async fn state_values(room: &Room, event_type: &str) -> Vec<Value> {
    let events = room
        .get_state_events(StateEventType::from(event_type))
        .await
        .unwrap_or_default();
    events
        .into_iter()
        .filter_map(|event| match event {
            RawAnySyncOrStrippedState::Sync(raw) => raw.deserialize_as_unchecked().ok(),
            RawAnySyncOrStrippedState::Stripped(raw) => raw.deserialize_as_unchecked().ok(),
        })
        .collect()
}

/// `(state key, sender, content)` of announcements.
pub(super) fn announcements(events: &[Value]) -> Vec<(String, String, Value)> {
    events
        .iter()
        .filter_map(|event| {
            Some((
                event["state_key"].as_str()?.to_owned(),
                event["sender"].as_str()?.to_owned(),
                event["content"].clone(),
            ))
        })
        .collect()
}

impl Core {
    /// Follow raw sync here so an open timeline around an older message
    /// sees role changes too, independently of the visible event filter.
    pub(super) async fn forward_senders(self, room: Room) {
        let mut updates = MemberUpdates::new(&room).await;
        loop {
            let tags = updates.tags();
            let senders = senders_with_tags(&room, &tags).await;
            self.emit(CoreEvent::RoomSenders {
                room_id: room.room_id().to_string(),
                senders,
            });
            if !updates.changed().await {
                return;
            }
        }
    }

    /// The power tags, bots and via servers of a room, read from its state.
    /// Ask again when the room's permissions change.
    pub fn room_senders(&self, room_id: String) -> CoreFuture<RoomSenders> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            Ok(load_senders(&room).await)
        })
    }
}

pub(super) async fn load_senders(room: &Room) -> RoomSenders {
    let tags = crate::room_settings::local_role_tags(room).await;
    senders_with_tags(room, &tags).await
}

async fn senders_with_tags(room: &Room, tags: &Value) -> RoomSenders {
    let levels = state_values(room, "m.room.power_levels").await;
    let levels = levels.first().map_or(Value::Null, |e| e["content"].clone());
    let create = state_values(room, "m.room.create").await;
    let create = create.first().cloned().unwrap_or(Value::Null);
    let creators = creators(&create);
    let bots = bots(
        &announcements(&state_values(room, BOT_EVENT).await),
        &announcements(&state_values(room, BOT_COMMANDS_EVENT).await),
    );
    let members: Vec<String> = room
        .members_no_sync(RoomMemberships::JOIN)
        .await
        .map(|members| members.iter().map(|m| m.user_id().to_string()).collect())
        .unwrap_or_default();
    let via = via_servers(&levels, &creators, create["sender"].as_str(), &members);
    let mut senders = RoomSenders::new(&levels, tags, creators, bots, via);
    senders.direct = room.is_direct().await.unwrap_or(false);
    senders
}
