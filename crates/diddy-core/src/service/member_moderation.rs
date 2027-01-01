//! What the profile card needs beyond the commands of `slash.rs` (which
//! kick, ban, unban and take back invites): where a member stands in a room
//! and what the user may do to them, power level changes, and the rooms
//! shared with somebody. The rules are in `crate::member_moderation`.

use anyhow::{Context, Result};
use matrix_sdk::ruma::api::client::membership::get_mutual_rooms;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::events::room::power_levels::RoomPowerLevels;
use matrix_sdk::ruma::{Int, UserId};
use matrix_sdk::{Client, Room};
use tracing::debug;

use super::membership::{find_room, power_level};
use super::senders::load_senders;
use super::{Core, CoreFuture};
use crate::bot_announcements::RoomBots;
use crate::member_moderation::{ActionLevels, MemberModeration, MemberStanding, MembershipChange};
use crate::shared_rooms::{joined_memberships, rooms_joined_by};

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
            let bots = core.inner.bots.known(room.room_id());
            Ok(moderation_of(&room, &user_id, &bots).await)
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
            let power =
                Int::new(power).context(diddy_i18n::t!("That power level is out of range."))?;
            room.update_power_levels(vec![(&user_id, power)])
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not change the power level"))?;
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
}

use super::ignored_users::parse_user;

pub(super) fn action_levels(levels: &RoomPowerLevels) -> ActionLevels {
    ActionLevels {
        kick: levels.kick.into(),
        ban: levels.ban.into(),
        invite: levels.invite.into(),
        change_power: levels.for_state(StateEventType::RoomPowerLevels).into(),
    }
}

async fn moderation_of(room: &Room, user_id: &UserId, bots: &RoomBots) -> MemberModeration {
    let own = room.own_user_id();
    let levels = room.power_levels_or_default().await;
    let member = room
        .get_member(user_id)
        .await
        .inspect_err(|err| debug!("reading the member failed: {err:#}"));
    let (standing, change) = match &member {
        Ok(Some(member)) => {
            let event = member.event();
            let change = MembershipChange {
                by: Some(event.sender().to_string()),
                reason: event.reason().map(str::to_owned),
                at_ms: event.timestamp().map(u64::from),
            };
            (standing_of(member.membership()), Some(change))
        }
        Ok(None) => (MemberStanding::Left, None),
        Err(_) => (MemberStanding::Unknown, None),
    };
    let senders = load_senders(room, bots).await;
    MemberModeration {
        room_id: room.room_id().to_string(),
        user_id: user_id.to_string(),
        own_user_id: own.to_string(),
        is_space: room.is_space(),
        own_power: power_level(levels.for_user(own)),
        target_power: power_level(levels.for_user(user_id)),
        levels: action_levels(&levels),
        may_delete_messages: levels.user_can_redact_event_of_other(own),
        standing,
        change,
        senders,
    }
}

fn standing_of(membership: &MembershipState) -> MemberStanding {
    match membership {
        MembershipState::Join => MemberStanding::Joined,
        MembershipState::Invite => MemberStanding::Invited,
        MembershipState::Leave => MemberStanding::Left,
        MembershipState::Ban => MemberStanding::Banned,
        MembershipState::Knock => MemberStanding::Knocked,
        _ => MemberStanding::Unknown,
    }
}

async fn mutual_rooms_stable(client: &Client, user_id: &UserId) -> Result<Vec<String>> {
    let mut rooms = Vec::new();
    let mut from = None;
    for _ in 0..MUTUAL_ROOM_PAGES {
        let mut request = get_mutual_rooms::v1::Request::new(user_id.to_owned());
        request.from = from;
        let response = client.send(request).await.map_err(crate::tasks::error)?;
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
        let response = client.send(request).await.map_err(crate::tasks::error)?;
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
    let memberships = joined_memberships(client, &[user_id.to_owned()]).await;
    rooms_joined_by(&memberships, user_id)
        .map(ToString::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{RoomId, user_id};
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use serde_json::{Value, json};

    use super::*;
    use crate::member_moderation::PowerChange;
    use crate::trust::server_tests::{ROOM, sync_room};

    /// The SDK names the creator of a room of any version, but only from
    /// version 12 on are they above all levels. The card believed it of every
    /// room, so it offered an admin to ban other admins and did not warn
    /// before sharing their level.
    #[tokio::test]
    async fn only_new_rooms_put_their_creator_above_all_levels() {
        for (version, unlimited) in [("10", false), ("12", true)] {
            let server = MatrixMockServer::new().await;
            let client = server.client_builder().build().await;
            let own = client.user_id().unwrap();
            let admin = user_id!("@bob:example.org");
            let mut users = json!({ (admin.as_str()): 100 });
            // From version 12 on the creator is not listed there.
            if !unlimited {
                users[own.as_str()] = json!(100);
            }
            let state = |kind: &str, content: Value| {
                json!({
                    "type": kind,
                    "state_key": "",
                    "event_id": format!("${kind}"),
                    "sender": own,
                    "origin_server_ts": 1,
                    "content": content,
                })
            };
            let events = [
                state("m.room.create", json!({ "room_version": version })),
                state("m.room.power_levels", json!({ "users": users })),
            ];
            sync_room(&server, &client, "1", &events).await;
            let room = client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap();
            let bots = RoomBots::default();

            let of_admin = moderation_of(&room, admin, &bots).await;
            assert_eq!(of_admin.may_ban(), unlimited, "version {version}");
            let carol = user_id!("@carol:example.org");
            let of_member = moderation_of(&room, carol, &bots).await;
            let expected = if unlimited {
                PowerChange::Apply
            } else {
                PowerChange::ConfirmSharedPower
            };
            assert_eq!(of_member.power_change(100), expected, "version {version}");
        }
    }
}
