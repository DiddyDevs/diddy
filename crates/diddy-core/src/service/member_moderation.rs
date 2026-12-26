//! What the profile card needs beyond the commands of `slash.rs` (which
//! kick, ban, unban and take back invites): where a member stands in a room
//! and what the user may do to them, power level changes, and the rooms
//! shared with somebody. The rules are in `crate::member_moderation`.

use anyhow::{Context, Result, anyhow};
use matrix_sdk::Client;
use matrix_sdk::ruma::api::client::membership::get_mutual_rooms;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::{Int, OwnedUserId, UserId};
use tracing::debug;

use super::membership::{find_room, power_level};
use super::senders::load_senders;
use super::{Core, CoreFuture};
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
            let own = room.own_user_id().to_owned();
            let levels = room.power_levels_or_default().await;
            let creators = room.creators().unwrap_or_default();
            let member = room
                .get_member(&user_id)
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
            let bots = core.inner.bots.known(room.room_id());
            let senders = load_senders(&room, &bots).await;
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
                senders,
            })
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

fn parse_user(user_id: &str) -> Result<OwnedUserId> {
    UserId::parse(user_id.trim()).map_err(|_| {
        anyhow!(diddy_i18n::t!(
            "That is not a valid Matrix ID, e.g. @alice:example.org."
        ))
    })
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
