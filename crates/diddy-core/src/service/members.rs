//! The member list of the room whose member panel is open, kept up to date,
//! with the room's power tags and bots.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::sync::{RoomUpdate, State};
use matrix_sdk::{Room, RoomMemberships};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tracing::warn;

use super::membership::power_level;
use super::{Core, CoreEvent};
use crate::membership::{MemberSummary, Membership, RoomMembers};
use crate::power_tags::{
    BOT_COMMANDS_EVENT, BOT_EVENT, POWER_TAGS_EVENT, PowerTags, announces_bot, parse_power_tags,
};

/// A busy room changes many members at once; they are reported together.
const SETTLE: Duration = Duration::from_millis(500);

/// There is one member panel, so one watcher.
#[derive(Default)]
pub(super) struct MemberWatch {
    current: Mutex<Option<(String, JoinHandle<()>)>>,
}

impl MemberWatch {
    fn lock(&self) -> MutexGuard<'_, Option<(String, JoinHandle<()>)>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_watching(&self, room_id: &str) -> bool {
        self.lock().as_ref().is_some_and(|(id, _)| id == room_id)
    }

    pub(super) fn close(&self) {
        if let Some((_, task)) = self.lock().take() {
            task.abort();
        }
    }
}

impl Core {
    /// Sends [`CoreEvent::Members`] for `room_id` now and whenever its members
    /// or power levels change, until [`Core::close_members`] or the next call.
    pub fn open_members(&self, room_id: String) {
        // Not inside a spawned task, so a following `close_members` cannot
        // overtake it.
        let mut current = self.inner.members.lock();
        if let Some((_, task)) = current.take() {
            task.abort();
        }
        let task = self.spawn(self.clone().watch_members(room_id.clone()));
        *current = Some((room_id, task));
    }

    /// The joined and invited members once, for autocomplete and for labelling
    /// people in the call view. Unlike
    /// [`Core::open_members`] it does not watch and does not disturb the
    /// member panel.
    pub fn room_members(&self, room_id: String) -> super::CoreFuture<RoomMembers> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            load_members(&room, false).await
        })
    }

    pub fn close_members(&self, room_id: &str) {
        if self.inner.members.is_watching(room_id) {
            self.inner.members.close();
        }
    }

    /// Reads the list again after a change of our own, ahead of sync.
    pub(super) fn reload_members(&self, room_id: &str) {
        if self.inner.members.is_watching(room_id) {
            self.open_members(room_id.to_owned());
        }
    }

    async fn watch_members(self, room_id: String) {
        let room = async {
            let client = self.client().await?;
            let id = RoomId::parse(&room_id)?;
            let room = client.get_room(&id).context("unknown room")?;
            // Subscribed before the first load, so no change falls in between.
            let updates = client.subscribe_to_room_updates(&id);
            anyhow::Ok((room, updates))
        }
        .await;
        let (room, mut updates) = match room {
            Ok(found) => found,
            Err(err) => {
                self.emit(CoreEvent::Members {
                    room_id,
                    result: Err(format!("{err:#}")),
                });
                return;
            }
        };
        loop {
            let result = load_members(&room, true).await.map_err(|err| {
                warn!("loading the members failed: {err:#}");
                format!("Could not load the members: {err}")
            });
            self.emit(CoreEvent::Members {
                room_id: room_id.clone(),
                result,
            });
            loop {
                match updates.recv().await {
                    Ok(update) if !changes_members(&update) => continue,
                    Ok(_) | Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => return,
                }
            }
            tokio::time::sleep(SETTLE).await;
            updates = updates.resubscribe();
        }
    }
}

/// The joined and invited members, and with `all` also those who left, were
/// kicked or were banned.
async fn load_members(room: &Room, all: bool) -> Result<RoomMembers> {
    let memberships = if all {
        RoomMemberships::JOIN
            | RoomMemberships::INVITE
            | RoomMemberships::LEAVE
            | RoomMemberships::BAN
    } else {
        RoomMemberships::ACTIVE
    };
    // The first form asks the server, because sync only sends the members
    // needed to show recent messages.
    let (members, incomplete) = match room.members(memberships).await {
        Ok(members) => (members, false),
        Err(err) => {
            warn!("fetching the members failed: {err:#}");
            (room.members_no_sync(memberships).await?, true)
        }
    };
    let can_invite = room
        .power_levels_or_default()
        .await
        .user_can_invite(room.own_user_id());
    let bots = room_bots(room).await;
    let members = members
        .iter()
        .filter_map(|member| {
            let event = member.event();
            let user_id = member.user_id().to_string();
            Some(MemberSummary {
                membership: Membership::from_event(
                    member.membership(),
                    event.sender().as_str(),
                    &user_id,
                )?,
                since: event.origin_server_ts().map(|ts| ts.0.into()),
                bot: bots.contains(&user_id),
                display_name: member.display_name().map(str::to_owned),
                avatar_url: member.avatar_url().map(|url| url.to_string()),
                power_level: power_level(member.power_level()),
                user_id,
            })
        })
        .collect();
    Ok(RoomMembers {
        members,
        can_invite,
        incomplete,
        power_tags: room_power_tags(room).await,
    })
}

fn state_json(event: &RawAnySyncOrStrippedState) -> Option<Value> {
    match event {
        RawAnySyncOrStrippedState::Sync(raw) => raw.deserialize_as_unchecked().ok(),
        RawAnySyncOrStrippedState::Stripped(raw) => raw.deserialize_as_unchecked().ok(),
    }
}

/// The room's own power tags; none if they cannot be read.
async fn room_power_tags(room: &Room) -> PowerTags {
    match room
        .get_state_event(StateEventType::from(POWER_TAGS_EVENT), "")
        .await
    {
        Ok(event) => event
            .as_ref()
            .and_then(state_json)
            .and_then(|event| event.get("content").map(parse_power_tags))
            .unwrap_or_default(),
        Err(err) => {
            warn!("reading the power tags failed: {err:#}");
            PowerTags::new()
        }
    }
}

/// The users who announced themselves as bots in the room.
async fn room_bots(room: &Room) -> HashSet<String> {
    let mut bots = HashSet::new();
    for kind in [BOT_EVENT, BOT_COMMANDS_EVENT] {
        let events = match room.get_state_events(StateEventType::from(kind)).await {
            Ok(events) => events,
            Err(err) => {
                warn!("reading the bots failed: {err:#}");
                continue;
            }
        };
        for event in events.iter().filter_map(state_json) {
            let text = |field: &str| event.get(field).and_then(Value::as_str).unwrap_or_default();
            let content = event.get("content").unwrap_or(&Value::Null);
            if announces_bot(text("state_key"), text("sender"), content) {
                bots.insert(text("state_key").to_owned());
            }
        }
    }
    bots
}

/// Whether a sync update can have changed the member list. Most are messages,
/// and reading a large room's members again for each would be wasteful.
fn changes_members(update: &RoomUpdate) -> bool {
    let RoomUpdate::Joined { updates, .. } = update else {
        return true;
    };
    let (State::Before(state) | State::After(state)) = &updates.state;
    state
        .iter()
        .map(|event| event.get_field::<String>("type"))
        .chain(
            updates
                .timeline
                .events
                .iter()
                .map(|event| event.raw().get_field::<String>("type")),
        )
        .any(|kind| {
            kind.ok()
                .flatten()
                .is_some_and(|kind| is_member_type(&kind))
        })
}

fn is_member_type(event_type: &str) -> bool {
    matches!(
        event_type,
        "m.room.member" | "m.room.power_levels" | POWER_TAGS_EVENT | BOT_EVENT | BOT_COMMANDS_EVENT
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_member_and_power_level_events_reload() {
        assert!(is_member_type("m.room.member"));
        assert!(is_member_type("m.room.power_levels"));
        assert!(is_member_type("in.cinny.room.power_level_tags"));
        assert!(is_member_type("dev.diddy.bot"));
        assert!(!is_member_type("m.room.message"));
        assert!(!is_member_type("m.reaction"));
    }
}
