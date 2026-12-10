//! The member list of the room whose member panel is open, kept up to date.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::sync::{RoomUpdate, State};
use matrix_sdk::{Room, RoomMemberships};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tracing::warn;

use super::membership::power_level;
use super::{Core, CoreEvent};
use crate::membership::{MemberSummary, RoomMembers};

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
            load_members(&room).await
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
            let result = load_members(&room).await.map_err(|err| {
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

async fn load_members(room: &Room) -> Result<RoomMembers> {
    // The first form asks the server, because sync only sends the members
    // needed to show recent messages.
    let (members, incomplete) = match room.members(RoomMemberships::ACTIVE).await {
        Ok(members) => (members, false),
        Err(err) => {
            warn!("fetching the members failed: {err:#}");
            (room.members_no_sync(RoomMemberships::ACTIVE).await?, true)
        }
    };
    let can_invite = room
        .power_levels_or_default()
        .await
        .user_can_invite(room.own_user_id());
    let members = members
        .iter()
        .map(|member| MemberSummary {
            user_id: member.user_id().to_string(),
            display_name: member.display_name().map(str::to_owned),
            avatar_url: member.avatar_url().map(|url| url.to_string()),
            power_level: power_level(member.power_level()),
            invited: *member.membership() == MembershipState::Invite,
        })
        .collect();
    Ok(RoomMembers {
        members,
        can_invite,
        incomplete,
    })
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
    matches!(event_type, "m.room.member" | "m.room.power_levels")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_member_and_power_level_events_reload() {
        assert!(is_member_type("m.room.member"));
        assert!(is_member_type("m.room.power_levels"));
        assert!(!is_member_type("m.room.message"));
        assert!(!is_member_type("m.reaction"));
    }
}
