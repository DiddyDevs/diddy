//! Reads what the timeline shows next to a sender's name: see [`crate::senders`].

use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::{Room, RoomMemberships};
use serde_json::Value;

use super::members::MemberUpdates;
use super::{Core, CoreEvent, CoreFuture};
use crate::bot_announcements::RoomBots;
use crate::senders::{RoomSenders, creators, via_servers};

/// All state events of one type as JSON, empty if there are none.
async fn state_values(room: &Room, event_type: &str) -> Vec<Value> {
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

impl Core {
    /// Follow raw sync here so an open timeline around an older message
    /// sees role changes too, independently of the visible event filter.
    pub(super) async fn forward_senders(self, room: Room) {
        let mut updates = MemberUpdates::new(&self, &room).await;
        // The eager call observation that used to run for every joined room
        // synced the whole member list (#594 gates it on calls alone). This
        // open room fetches it itself and reports again once it lands, so the
        // via servers and the name disambiguation see the whole room. The
        // first report does not wait for it: until then the via servers come
        // from the members sync already delivered. The fetch runs inside this
        // task, so closing the room cancels it, and every report reads the
        // current role tags, so a late member list never brings back older
        // ones. Skip the second report if the member list is already complete.
        let sync_members = room.sync_members();
        tokio::pin!(sync_members);
        let mut members_pending = !room.are_members_synced();
        let cache = self.inner.timelines.room_cache(room.room_id());
        let mut forgotten = cache.as_ref().map(|cache| cache.forgotten());
        let mut kept = cache.as_ref().and_then(|cache| cache.senders().get());
        loop {
            let (tags, bots) = (updates.tags(), updates.bots());
            // What was kept is for the first report: each after that is because of a change.
            let known = (kept.take())
                .filter(|(with_tags, with_bots, _)| *with_tags == tags && *with_bots == bots)
                .map(|(_, _, senders)| RoomSenders {
                    // From the account, so no change of the room tells of it.
                    direct: !room.direct_targets().is_empty(),
                    ..senders
                });
            let from_kept = known.is_some();
            let senders = match known {
                Some(senders) => senders,
                None => {
                    let ticket = cache.as_ref().map(|cache| cache.senders().ticket());
                    let senders = senders_with(&room, &tags, &bots).await;
                    if let (Some(cache), Some(ticket)) = (&cache, ticket) {
                        let keep = (tags, bots, senders.clone());
                        cache.senders().keep(ticket, keep);
                    }
                    senders
                }
            };
            self.emit(CoreEvent::RoomSenders {
                room_id: room.room_id().to_string(),
                senders,
            });
            loop {
                tokio::select! {
                    synced = &mut sync_members, if members_pending => {
                        members_pending = false;
                        if synced.is_ok() {
                            break;
                        }
                    }
                    // A change from before the room was opened, which the updates do not tell of.
                    Some(Ok(())) = async {
                        match &mut forgotten {
                            Some(forgotten) => Some(forgotten.changed().await),
                            None => std::future::pending().await,
                        }
                    }, if from_kept => break,
                    changed = updates.changed() => {
                        if !changed {
                            return;
                        }
                        break;
                    }
                }
            }
        }
    }

    /// The power tags, bots and via servers of a room, read from its state.
    /// Ask again when the room's permissions change.
    pub fn room_senders(&self, room_id: String) -> CoreFuture<RoomSenders> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = super::membership::find_room(&client, &room_id)?;
            let bots = core.bots_once(&room).await;
            Ok(load_senders(&room, &bots).await)
        })
    }
}

pub(super) async fn load_senders(room: &Room, bots: &RoomBots) -> RoomSenders {
    let tags = crate::room_settings::local_role_tags(room).await;
    senders_with(room, &tags, bots).await
}

async fn senders_with(room: &Room, tags: &Value, bots: &RoomBots) -> RoomSenders {
    // Routing only needs the ID index. Loading full members also decrypts
    // every member event and profile each time the room is opened. Run all
    // local store lookups side by side instead of waiting on them one by one.
    let client = room.client();
    let state_store = client.state_store();
    let (levels, create, members) = tokio::join!(
        state_values(room, "m.room.power_levels"),
        state_values(room, "m.room.create"),
        state_store.get_user_ids(room.room_id(), RoomMemberships::JOIN),
    );
    let levels = levels.first().map_or(Value::Null, |e| e["content"].clone());
    let create = create.first().cloned().unwrap_or(Value::Null);
    let creators = creators(&create);
    let members = members.unwrap_or_default();
    let via = via_servers(&levels, &creators, create["sender"].as_str(), &members);
    let mut senders = RoomSenders::new(&levels, tags, creators, bots.users(), via);
    senders.direct = !room.direct_targets().is_empty();
    senders
}
