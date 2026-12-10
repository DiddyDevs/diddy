//! Moderating members (kick, ban, unban, cancel invites, power levels), the
//! account's ignore list and the rooms shared with somebody: commands on
//! `Core` for the profile card. The rules are in `crate::moderation`.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow};
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::api::client::membership::get_mutual_rooms;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::events::ignored_user_list::IgnoredUserListEventContent;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::events::room::power_levels::RoomPowerLevels;
use matrix_sdk::ruma::{Int, OwnedUserId, UserId};
use matrix_sdk::{Client, Room, RoomMemberships};
use tracing::debug;

use super::membership::{find_room, power_level};
use super::{Core, CoreFuture};
use crate::membership::CREATOR_POWER;
use crate::moderation::{
    ActionLevels, MemberModeration, MembershipChange, POWER_TAGS_EVENT, PowerTags, Standing,
    parse_power_tags,
};

/// Pages of the mutual rooms endpoint read at most.
const MUTUAL_ROOM_PAGES: usize = 10;

impl Core {
    /// What the user may do to `user_id` in `room_id`, and where they stand.
    /// Loads the member list if needed.
    pub fn member_moderation(
        &self,
        room_id: String,
        user_id: String,
    ) -> CoreFuture<MemberModeration> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let user_id = parse_user(&user_id)?;
            let own = room.own_user_id().to_owned();
            let levels = room.power_levels_or_default().await;
            let creators = room.creators().unwrap_or_default();
            let member = room
                .get_member(&user_id)
                .await
                .inspect_err(|err| debug!("reading the member failed: {err:#}"))
                .ok()
                .flatten();
            let (standing, change) = match &member {
                Some(member) => {
                    let event = member.event();
                    let change = MembershipChange {
                        by: Some(event.sender().to_string()),
                        reason: event.reason().map(str::to_owned),
                        at_ms: event.timestamp().map(u64::from),
                    };
                    (standing_of(member.membership()), Some(change))
                }
                None => (Standing::Unknown, None),
            };
            let custom = room_power_tags(&room).await;
            Ok(MemberModeration {
                room_id,
                user_id: user_id.to_string(),
                own_user_id: own.to_string(),
                is_space: room.is_space(),
                own_power: power_level(levels.for_user(&own)),
                target_power: power_level(levels.for_user(&user_id)),
                own_creator: creators.contains(&own),
                target_creator: creators.contains(&user_id),
                levels: ActionLevels {
                    kick: levels.kick.into(),
                    ban: levels.ban.into(),
                    invite: levels.invite.into(),
                    change_power: levels.for_state(StateEventType::RoomPowerLevels).into(),
                },
                standing,
                change,
                tags: PowerTags::new(custom, used_powers(&levels)),
            })
        })
    }

    /// Removes a member from the room; they may come back if it lets them.
    pub fn kick_user(
        &self,
        room_id: String,
        user_id: String,
        reason: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let user_id = parse_user(&user_id)?;
            room.kick_user(&user_id, reason.as_deref())
                .await
                .context("Could not kick the user")?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    /// Takes back an invite (a kick of an invited member).
    pub fn cancel_invite(
        &self,
        room_id: String,
        user_id: String,
        reason: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let user_id = parse_user(&user_id)?;
            room.kick_user(&user_id, reason.as_deref())
                .await
                .context("Could not cancel the invite")?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    /// Removes a member from the room and keeps them out.
    pub fn ban_user(
        &self,
        room_id: String,
        user_id: String,
        reason: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let user_id = parse_user(&user_id)?;
            room.ban_user(&user_id, reason.as_deref())
                .await
                .context("Could not ban the user")?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    pub fn unban_user(
        &self,
        room_id: String,
        user_id: String,
        reason: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let user_id = parse_user(&user_id)?;
            room.unban_user(&user_id, reason.as_deref())
                .await
                .context("Could not unban the user")?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    /// Gives a member another power level. The server checks the rules
    /// again; [`MemberModeration::power_change`] says what to ask first.
    pub fn set_member_power_level(
        &self,
        room_id: String,
        user_id: String,
        power: i64,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let user_id = parse_user(&user_id)?;
            let power = Int::new(power).context("That power level is out of range.")?;
            room.update_power_levels(vec![(&user_id, power)])
                .await
                .context("Could not change the power level")?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    /// The rooms and spaces the user shares with `user_id`, as the server
    /// tells (MSC2666), else as far as the local member lists know.
    pub fn mutual_rooms(&self, user_id: String) -> CoreFuture<Vec<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user_id = parse_user(&user_id)?;
            match mutual_rooms_stable(&client, &user_id).await {
                Ok(rooms) => return Ok(rooms),
                Err(err) => debug!("stable mutual rooms failed: {err:#}"),
            }
            match mutual_rooms_unstable(&client, &user_id).await {
                Ok(rooms) => return Ok(rooms),
                Err(err) => debug!("unstable mutual rooms failed: {err:#}"),
            }
            Ok(mutual_rooms_locally(&client, &user_id).await)
        })
    }

    /// Matrix IDs on the account's ignore list (#76).
    pub fn ignored_users(&self) -> CoreFuture<Vec<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let Some(raw) = client
                .account()
                .account_data::<IgnoredUserListEventContent>()
                .await
                .context("Could not read the blocked users.")?
            else {
                return Ok(Vec::new());
            };
            let content = raw
                .deserialize()
                .context("Could not read the blocked users.")?;
            let mut users: Vec<String> = content
                .ignored_users
                .keys()
                .map(ToString::to_string)
                .collect();
            users.sort();
            Ok(users)
        })
    }

    /// Puts `user_id` on the ignore list: their messages and invites no
    /// longer arrive.
    pub fn ignore_user(&self, user_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user_id = parse_user(&user_id)?;
            if client.user_id() == Some(&*user_id) {
                return Err(anyhow!("You cannot block yourself."));
            }
            client
                .account()
                .ignore_user(&user_id)
                .await
                .context("Could not block the user")
        })
    }

    pub fn unignore_user(&self, user_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user_id = parse_user(&user_id)?;
            client
                .account()
                .unignore_user(&user_id)
                .await
                .context("Could not unblock the user")
        })
    }
}

fn parse_user(user_id: &str) -> Result<OwnedUserId> {
    UserId::parse(user_id.trim())
        .map_err(|_| anyhow!("That is not a valid Matrix ID, e.g. @alice:example.org."))
}

fn standing_of(membership: &MembershipState) -> Standing {
    match membership {
        MembershipState::Join => Standing::Joined,
        MembershipState::Invite => Standing::Invited,
        MembershipState::Leave => Standing::Left,
        MembershipState::Ban => Standing::Banned,
        MembershipState::Knock => Standing::Knocked,
        _ => Standing::Unknown,
    }
}

/// The room's own names for power levels; none if it has not set any.
async fn room_power_tags(room: &Room) -> BTreeMap<i64, crate::moderation::PowerTag> {
    let event = room
        .get_state_event(StateEventType::from(POWER_TAGS_EVENT), "")
        .await
        .inspect_err(|err| debug!("reading the power tags failed: {err:#}"))
        .ok()
        .flatten();
    let content = match event {
        Some(RawAnySyncOrStrippedState::Sync(raw)) => {
            raw.get_field::<serde_json::Value>("content").ok().flatten()
        }
        Some(RawAnySyncOrStrippedState::Stripped(raw)) => {
            raw.get_field::<serde_json::Value>("content").ok().flatten()
        }
        None => None,
    };
    content.as_ref().map(parse_power_tags).unwrap_or_default()
}

/// Every level the power levels mention, as the previous client lists them
/// in the picker.
fn used_powers(levels: &RoomPowerLevels) -> Vec<i64> {
    let mut powers: Vec<i64> = [
        levels.ban,
        levels.kick,
        levels.invite,
        levels.redact,
        levels.events_default,
        levels.state_default,
        levels.users_default,
        levels.notifications.room,
    ]
    .into_iter()
    .chain(levels.events.values().copied())
    .chain(levels.users.values().copied())
    .map(i64::from)
    .collect();
    powers.retain(|power| *power != CREATOR_POWER);
    powers
}

async fn mutual_rooms_stable(client: &Client, user_id: &UserId) -> Result<Vec<String>> {
    let mut rooms = Vec::new();
    let mut from = None;
    for _ in 0..MUTUAL_ROOM_PAGES {
        let mut request = get_mutual_rooms::v1::Request::new(user_id.to_owned());
        request.from = from;
        let response = client.send(request).await?;
        rooms.extend(response.joined.iter().map(ToString::to_string));
        from = response.next_batch;
        if from.is_none() {
            break;
        }
    }
    Ok(rooms)
}

async fn mutual_rooms_unstable(client: &Client, user_id: &UserId) -> Result<Vec<String>> {
    let mut rooms = Vec::new();
    let mut from = None;
    for _ in 0..MUTUAL_ROOM_PAGES {
        let mut request = get_mutual_rooms::msc2666::Request::new(user_id.to_owned());
        request.from = from;
        let response = client.send(request).await?;
        rooms.extend(response.joined.iter().map(ToString::to_string));
        from = response.next_batch;
        if from.is_none() {
            break;
        }
    }
    Ok(rooms)
}

/// The joined rooms whose stored member lists have `user_id` as joined. Lazy
/// loading leaves gaps, so this can miss rooms.
async fn mutual_rooms_locally(client: &Client, user_id: &UserId) -> Vec<String> {
    let mut rooms = Vec::new();
    for room in client.joined_rooms() {
        let joined = room
            .get_member_no_sync(user_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|member| RoomMemberships::JOIN.matches(member.membership()));
        if joined {
            rooms.push(room.room_id().to_string());
        }
    }
    rooms
}
