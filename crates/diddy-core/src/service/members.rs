//! The member list of the room whose member panel is open, kept up to date,
//! with the room's power tags and bots.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::tasks::task::JoinHandle;
use anyhow::{Context, Result};
use matrix_sdk::room::RoomMember;
use matrix_sdk::ruma::events::room::power_levels::RoomPowerLevels;
use matrix_sdk::ruma::{RoomId, UserId};
use matrix_sdk::sync::RoomUpdate;
use matrix_sdk::{Room, RoomMemberships};
use serde_json::Value;
use tokio::sync::{
    broadcast::{Receiver, error::RecvError},
    watch,
};
use tracing::warn;

use super::membership::power_level;
use super::{Core, CoreEvent};
use crate::asked_state::Record;
use crate::bot_announcements::{Announcement, RoomBots};
use crate::membership::{MemberSummary, Membership, RoomMembers, shown_name};
use crate::room_settings::{has_state_type, local_role_tags, role_tags, watch_role_tags};
use crate::senders::parse_tags;
use crate::timeline::{MemberProfile, member_profiles};

/// A busy room changes many members at once; they are reported together.
const SETTLE: Duration = Duration::from_millis(500);

/// Somebody as the room knows them, see [`Core::room_people`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomPerson {
    pub name: String,
    pub avatar_url: Option<String>,
}

/// There is one member panel, so one watcher.
#[derive(Default)]
pub(super) struct MemberWatch {
    current: Mutex<Option<(String, bool, JoinHandle<()>)>>,
}

impl MemberWatch {
    fn lock(&self) -> MutexGuard<'_, Option<(String, bool, JoinHandle<()>)>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn watching_mode(&self, room_id: &str) -> Option<bool> {
        self.lock()
            .as_ref()
            .filter(|(id, _, _)| id == room_id)
            .map(|(_, include_historic, _)| *include_historic)
    }

    fn is_watching(&self, room_id: &str) -> bool {
        self.watching_mode(room_id).is_some()
    }

    pub(super) fn close(&self) {
        if let Some((_, _, task)) = self.lock().take() {
            task.abort();
        }
    }
}

impl Core {
    /// Sends [`CoreEvent::Members`] for `room_id` now and whenever its members
    /// or power levels change, until [`Core::close_members`] or the next call.
    /// Loads active (joined and invited) members by default; call
    /// [`Core::open_all_members`] when historic left/kicked/banned members are
    /// requested.
    pub fn open_members(&self, room_id: String) {
        self.open_members_with(room_id, false);
    }

    /// Like [`Core::open_members`], also loading historic left, kicked and
    /// banned members.
    pub fn open_all_members(&self, room_id: String) {
        self.open_members_with(room_id, true);
    }

    fn open_members_with(&self, room_id: String, include_historic: bool) {
        // Not inside a spawned task, so a following `close_members` cannot
        // overtake it.
        let mut current = self.inner.members.lock();
        if let Some((_, _, task)) = current.take() {
            task.abort();
        }
        let task = self.spawn(
            self.clone()
                .watch_members(room_id.clone(), include_historic),
        );
        *current = Some((room_id, include_historic, task));
    }

    /// The names and pictures of `users` in the room. Those this device does not
    /// know yet are left out if the homeserver does not answer.
    pub fn room_people(
        &self,
        room_id: String,
        users: Vec<String>,
    ) -> super::CoreFuture<HashMap<String, RoomPerson>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            let users: Vec<_> = users
                .iter()
                .filter_map(|user| UserId::parse(user).ok())
                .collect();
            let known = |profiles: Option<HashMap<_, MemberProfile>>| profiles.unwrap_or_default();
            let mut profiles = known(member_profiles(&room, &users).await);
            if profiles.len() < users.len() {
                // The room's members were never loaded whole.
                if let Err(err) = room.members(RoomMemberships::JOIN).await {
                    warn!("loading the members of a call failed: {err}");
                }
                profiles = known(member_profiles(&room, &users).await);
            }
            Ok(profiles
                .into_iter()
                .map(|(user_id, profile)| {
                    let person = RoomPerson {
                        name: shown_name(profile.name.as_deref(), user_id.as_str()).to_owned(),
                        avatar_url: profile.avatar_url,
                    };
                    (user_id.to_string(), person)
                })
                .collect())
        })
    }

    /// The joined and invited members once, for autocomplete. Unlike
    /// [`Core::open_members`] it does not watch and does not disturb the
    /// member panel.
    pub fn room_members(&self, room_id: String) -> super::CoreFuture<RoomMembers> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            let tags = local_role_tags(&room).await;
            let bots = core.inner.bots.known(room.room_id());
            load_members(&room, false, &tags, &bots).await
        })
    }

    /// Every member once, also those who left, were kicked or are banned, for
    /// the room settings. Like [`Core::room_members`] it leaves the member
    /// panel alone, which may show another room.
    pub fn room_member_list(&self, room_id: String) -> super::CoreFuture<RoomMembers> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            let tags = role_tags(&core.inner.role_tags, &room);
            let (tags, bots, fetched) =
                tokio::join!(tags, core.bots_once(&room), fetch_members(&room, true));
            Ok(summarize(&room, &fetched?, &tags, &bots))
        })
    }

    pub fn close_members(&self, room_id: &str) {
        if self.inner.members.is_watching(room_id) {
            self.inner.members.close();
        }
    }

    /// Reads the list again after a change of our own, ahead of sync.
    pub(super) fn reload_members(&self, room_id: &str) {
        if let Some(include_historic) = self.inner.members.watching_mode(room_id) {
            self.open_members_with(room_id.to_owned(), include_historic);
        }
    }

    async fn watch_members(self, room_id: String, include_historic: bool) {
        let room = async {
            let client = self.client().await?;
            let id = RoomId::parse(&room_id)?;
            let room = client.get_room(&id).context("unknown room")?;
            anyhow::Ok(room)
        }
        .await;
        let room = match room {
            Ok(found) => found,
            Err(err) => {
                self.emit(CoreEvent::Members {
                    room_id,
                    result: Err(format!("{err:#}")),
                });
                return;
            }
        };
        let mut updates = MemberUpdates::new(&self, &room).await;
        loop {
            let (tags, bots) = (updates.tags(), updates.bots());
            let result = load_members(&room, include_historic, &tags, &bots)
                .await
                .map_err(|err| {
                    warn!("loading the members failed: {err:#}");
                    diddy_i18n::t!("Could not load the members: {{error}}", error = err)
                });
            self.emit(CoreEvent::Members {
                room_id: room_id.clone(),
                result,
            });
            if !updates.changed().await {
                return;
            }
        }
    }
}

/// Member and sender lists use the same local state, server role names and
/// bots. Subscribe before the first read so a change cannot fall between them.
pub(super) struct MemberUpdates {
    room: Receiver<RoomUpdate>,
    roles: watch::Receiver<Value>,
    bots: watch::Receiver<Record<Announcement>>,
    /// The bots last read.
    known_bots: RoomBots,
}

impl MemberUpdates {
    pub(super) async fn new(core: &Core, room: &Room) -> Self {
        Self {
            room: room.client().subscribe_to_room_updates(room.room_id()),
            bots: core.follow_bots(room),
            known_bots: RoomBots::default(),
            roles: watch_role_tags(&core.inner.role_tags, room).await,
        }
    }

    pub(super) fn tags(&mut self) -> Value {
        self.roles.borrow_and_update().clone()
    }

    pub(super) fn bots(&mut self) -> RoomBots {
        self.known_bots = self.bots.borrow_and_update().known().clone();
        self.known_bots.clone()
    }

    pub(super) async fn changed(&mut self) -> bool {
        loop {
            tokio::select! {
                result = self.roles.changed() => return result.is_ok(),
                result = self.bots.changed() => match result {
                    // Only a request that went out or came back.
                    Ok(()) if *self.bots.borrow_and_update().known() == self.known_bots => continue,
                    result => return result.is_ok(),
                },
                result = self.room.recv() => match result {
                    Ok(update) if !changes_members(&update) => continue,
                    Ok(_) | Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => return false,
                }
            }
        }
        crate::tasks::time::sleep(SETTLE).await;
        self.room = self.room.resubscribe();
        true
    }
}

/// [`fetch_members`] with the room's power tags and bots.
async fn load_members(
    room: &Room,
    all: bool,
    tags: &Value,
    bots: &RoomBots,
) -> Result<RoomMembers> {
    let fetched = fetch_members(room, all).await?;
    Ok(summarize(room, &fetched, tags, bots))
}

struct FetchedMembers {
    members: Vec<RoomMember>,
    levels: RoomPowerLevels,
    /// The server did not answer: these are the ones the store has.
    incomplete: bool,
}

/// The members who joined, are invited or asked to join, and with `all` also those who left, were
/// kicked or were banned.
async fn fetch_members(room: &Room, all: bool) -> Result<FetchedMembers> {
    let memberships = if all {
        RoomMemberships::JOIN
            | RoomMemberships::INVITE
            | RoomMemberships::KNOCK
            | RoomMemberships::LEAVE
            | RoomMemberships::BAN
    } else {
        RoomMemberships::ACTIVE | RoomMemberships::KNOCK
    };
    // The first form asks the server, because sync only sends the members
    // needed to show recent messages. Read power levels alongside the member
    // query instead of serially.
    let members_fut = async {
        match room.members(memberships).await {
            Ok(members) => Ok((members, false)),
            Err(err) => {
                warn!("fetching the members failed: {err:#}");
                Ok::<_, anyhow::Error>((
                    room.members_no_sync(memberships)
                        .await
                        .map_err(crate::tasks::error)?,
                    true,
                ))
            }
        }
    };
    let (members_result, levels) = tokio::join!(members_fut, room.power_levels_or_default());
    let (members, incomplete) = members_result?;
    Ok(FetchedMembers {
        members,
        levels,
        incomplete,
    })
}

fn summarize(room: &Room, fetched: &FetchedMembers, tags: &Value, bots: &RoomBots) -> RoomMembers {
    let can_invite = fetched.levels.user_can_invite(room.own_user_id());
    let bots = bots.users();
    let power_tags = parse_tags(tags);
    let members = fetched
        .members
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
                display_name: crate::visible_text::clean_name(member.display_name()),
                avatar_url: member.avatar_url().map(|url| url.to_string()),
                power_level: power_level(member.power_level()),
                user_id,
            })
        })
        .collect();
    RoomMembers {
        members,
        can_invite,
        incomplete: fetched.incomplete,
        power_tags,
    }
}

/// Whether a sync update can have changed the member list. Most are messages,
/// and reading a large room's members again for each would be wasteful.
fn changes_members(update: &RoomUpdate) -> bool {
    let RoomUpdate::Joined { updates, .. } = update else {
        return true;
    };
    has_state_type(&updates.state, &updates.timeline.events, is_member_type)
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
        // Only the server response to a role change should reload the list.
        assert!(!is_member_type("in.cinny.room.power_level_tags"));
        // These reload it through the room's record of bots.
        assert!(!is_member_type("dev.diddy.bot"));
        assert!(!is_member_type("dev.diddy.commands"));
        assert!(!is_member_type("m.room.message"));
        assert!(!is_member_type("m.reaction"));
    }
}
