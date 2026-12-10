//! Reads rooms and spaces from the local store into plain data.

use std::collections::{HashMap, HashSet};

use matrix_sdk::deserialized_responses::SyncOrStrippedState;
use matrix_sdk::ruma::events::{SyncStateEvent, space::child::SpaceChildEventContent};
use matrix_sdk::{Client, Room};
use tracing::trace;

use crate::events::{RoomSummary, SpaceSummary};
use crate::spaces::{self, RawChild, RawSpace};

/// Everything the sidebar needs, computed from one pass over the joined rooms.
pub(crate) struct RoomState {
    pub spaces: Vec<SpaceSummary>,
    pub rooms: Vec<RoomSummary>,
}

pub(crate) async fn load(client: &Client) -> RoomState {
    let mut raw_spaces = Vec::new();
    let mut rooms = Vec::new();
    for room in client.joined_rooms() {
        let name = room_name(&room).await;
        if room.is_space() {
            raw_spaces.push(RawSpace {
                id: room.room_id().to_string(),
                name,
                avatar_url: room.avatar_url().map(|url| url.to_string()),
                children: space_children(&room).await,
            });
            continue;
        }
        let counts = room.unread_notification_counts();
        let (dm_user_id, dm_display_name) = dm_partner(&room).await;
        rooms.push(RoomSummary {
            id: room.room_id().to_string(),
            name,
            is_direct: room.is_direct().await.unwrap_or(false),
            unread_notifications: counts.notification_count,
            unread_highlights: counts.highlight_count,
            recency: room.recency_stamp().map(u64::from),
            parent_space_ids: Vec::new(),
            dm_user_id,
            dm_display_name,
            avatar_url: room.avatar_url().map(|url| url.to_string()),
            // Filled in by the core, which holds the push rules.
            notification_level: Default::default(),
        });
    }

    let room_ids: HashSet<String> = rooms.iter().map(|room| room.id.clone()).collect();
    let spaces = spaces::build_spaces(raw_spaces, &room_ids);
    let mut parents: HashMap<&str, Vec<String>> = spaces::parent_spaces_of(&spaces);
    for room in &mut rooms {
        if let Some(mut ids) = parents.remove(room.id.as_str()) {
            ids.sort();
            room.parent_space_ids = ids;
        }
    }
    crate::service::sort_rooms(&mut rooms);
    RoomState { spaces, rooms }
}

async fn room_name(room: &Room) -> String {
    match room.cached_display_name() {
        Some(name) => name.to_string(),
        None => match room.display_name().await {
            Ok(name) => name.to_string(),
            Err(_) => room.room_id().to_string(),
        },
    }
}

async fn space_children(space: &Room) -> Vec<RawChild> {
    let Ok(events) = space
        .get_state_events_static::<SpaceChildEventContent>()
        .await
    else {
        return Vec::new();
    };
    events
        .into_iter()
        .filter_map(|event| match event.deserialize() {
            // An empty `via` is how a child gets removed.
            Ok(SyncOrStrippedState::Sync(SyncStateEvent::Original(e)))
                if !e.content.via.is_empty() =>
            {
                Some(RawChild {
                    id: e.state_key.to_string(),
                    order: e.content.order.as_ref().map(|o| o.as_str().to_owned()),
                })
            }
            Ok(_) => None,
            Err(err) => {
                trace!(room_id = %space.room_id(), "skipping malformed m.space.child: {err}");
                None
            }
        })
        .collect()
}

/// The single other person of a direct chat, if there is exactly one.
async fn dm_partner(room: &Room) -> (Option<String>, Option<String>) {
    let targets = room.direct_targets();
    let mut users = targets.iter().filter_map(|target| target.as_user_id());
    let (Some(user), None) = (users.next(), users.next()) else {
        return (None, None);
    };
    let display_name = match room.get_member_no_sync(user).await {
        Ok(Some(member)) => member.display_name().map(str::to_owned),
        _ => None,
    };
    (Some(user.to_string()), display_name)
}
