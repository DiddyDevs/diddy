//! The room intro's data (`Core::room_intro`).

use anyhow::Context;
use matrix_sdk::deserialized_responses::SyncOrStrippedState;
use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::SyncStateEvent;
use matrix_sdk::ruma::events::room::create::RoomCreateEventContent;

use super::{Core, CoreFuture};
use crate::room_intro::{RoomIntroInfo, creator_label};

impl Core {
    /// Creator, creation time and predecessor of a room, and whether we may invite.
    pub fn room_intro(&self, room_id: String) -> CoreFuture<RoomIntroInfo> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            let mut info = RoomIntroInfo::default();
            if let Ok(levels) = room.power_levels().await {
                info.can_invite = levels.user_can_invite(room.own_user_id());
            }
            if let Some(predecessor) = room.predecessor_room() {
                info.predecessor_joined = client
                    .get_room(&predecessor.room_id)
                    .is_some_and(|old| old.state() == matrix_sdk::RoomState::Joined);
                info.predecessor_room_id = Some(predecessor.room_id.to_string());
            }
            if let Some(raw) = room
                .get_state_event_static::<RoomCreateEventContent>()
                .await?
                && let Ok(SyncOrStrippedState::Sync(SyncStateEvent::Original(event))) =
                    raw.deserialize()
            {
                // Deprecated in the spec, but servers still send it, and the
                // previous client opens the old room at that event.
                #[allow(deprecated)]
                let last_event = event
                    .content
                    .predecessor
                    .as_ref()
                    .filter(|old| info.predecessor_room_id.as_deref() == Some(old.room_id.as_str()))
                    .and_then(|old| old.event_id.as_ref());
                info.predecessor_event_id = last_event.map(ToString::to_string);
                let creator = event.sender;
                let name = match room.get_member_no_sync(&creator).await {
                    Ok(Some(member)) => member.display_name().map(str::to_owned),
                    _ => None,
                };
                info.creator_name = Some(creator_label(name.as_deref(), creator.as_str()));
                info.creator_id = Some(creator.to_string());
                info.created_ms = Some(u64::from(event.origin_server_ts.0));
            }
            Ok(info)
        })
    }
}
