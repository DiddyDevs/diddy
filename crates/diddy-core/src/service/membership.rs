//! Invites, joining, leaving, forgetting, creating rooms and inviting people:
//! commands on `Core`.
//!
//! A child module of `service` like `timelines`, to reach `Core`'s private
//! internals. Each command re-emits the room state itself, so the UI does not
//! have to wait for the next sync.

use diddy_i18n::t;
use web_time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use matrix_sdk::ruma::api::client::room::create_room::{self, RoomPowerLevelsContentOverride};
use matrix_sdk::ruma::api::error::{ErrorKind, RetryAfter};
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::power_levels::UserPowerLevel;
use matrix_sdk::ruma::events::space::child::SpaceChildEventContent;
use matrix_sdk::ruma::events::space::parent::SpaceParentEventContent;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{
    OwnedRoomAliasId, OwnedServerName, OwnedUserId, RoomAliasId, RoomId, RoomOrAliasId,
    RoomVersionId, UserId, assign,
};
use matrix_sdk::{Client, Room, RoomMemberships, RoomState};
use serde_json::json;
use tracing::warn;

use super::{Core, CoreFuture};
use crate::call_permissions::new_room_event_levels;
use crate::create_options::{
    RoomAccess, RoomVersions, creation_content, join_rules, sort_versions,
};
use crate::membership::{
    AskFirst, CREATOR_POWER, CreatedRoom, JoinAccess, JoinRefusal, LeaveFacts, LeaveWarning,
    NewRoom, OtherMember, alias_local_part, leave_warning, rate_limited_message,
};
use crate::room_address::{RoomAddress, parse_room_address};
use crate::shared_rooms::{joined_memberships, rooms_joined_by};

/// How long a link waits for the server to say which rooms the user is in, right
/// after signing in, and which one an alias stands for.
const RESOLVE_WAIT: Duration = Duration::from_secs(3);
/// How long a command waits for sync to describe a room we just entered.
const SYNC_WAIT: Duration = Duration::from_secs(10);
const SYNC_POLL: Duration = Duration::from_millis(100);

impl Core {
    /// Joins a room the user is invited to.
    pub fn accept_invite(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            // Asked before joining, while the invite still says so.
            let direct = room.is_direct().await.unwrap_or(false);
            if room.state() != RoomState::Joined
                && let Err(err) = room.join().await
            {
                let refusal = JoinRefusal::of(&err);
                bail!(refusal.message(None));
            }
            wait_for_room(&client, room.room_id(), direct).await;
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// Rejects an invite, and optionally ignores whoever sent it.
    pub fn decline_invite(&self, room_id: String, ignore_inviter: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            // Read before leaving: the SDK forgets a declined room.
            let inviter = if ignore_inviter {
                let details = room
                    .invite_details()
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!("Could not tell who sent the invite."))?;
                Some(details.inviter_id)
            } else {
                None
            };
            room.leave()
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not decline the invite."))?;
            core.emit_room_state(&client).await;
            if let Some(inviter) = inviter {
                client
                    .account()
                    .ignore_user(&inviter)
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!(
                        "The invite was declined, but the sender could not be ignored."
                    ))?;
            }
            Ok(())
        })
    }

    /// The ID of the room at `room` (alias or ID) if the user is in it. An alias
    /// that is not published in the room is known to the server only.
    pub fn joined_room_at(&self, room: String) -> CoreFuture<Option<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let target = RoomOrAliasId::parse(&room)?;
            let first_sync = async {
                while client.rooms().is_empty() {
                    crate::tasks::time::sleep(SYNC_POLL).await;
                }
            };
            let _ = crate::tasks::time::timeout(RESOLVE_WAIT, first_sync).await;
            if let Some(room) = joined_room(&client, &target) {
                return Ok(Some(room.room_id().to_string()));
            }
            let Ok(alias) = <&RoomAliasId>::try_from(&*target) else {
                return Ok(None);
            };
            let resolved =
                crate::tasks::time::timeout(RESOLVE_WAIT, client.resolve_room_alias(alias))
                    .await?
                    .map_err(crate::tasks::error)?;
            Ok(client
                .get_room(&resolved.room_id)
                .filter(|room| room.state() == RoomState::Joined)
                .map(|room| room.room_id().to_string()))
        })
    }

    /// Joins the room at `address` (alias, ID or `matrix.to` link) and returns
    /// its ID. Resolves right away for a room the user is already in.
    pub fn join_room(&self, address: String) -> CoreFuture<String> {
        match parse_room_address(&address) {
            Ok(address) => self.join_room_at(address),
            Err(err) => self.run(async move { Err(err.into()) }),
        }
    }

    /// [`Core::join_room`] for an address that is already taken apart, as
    /// the room directory and space listings hand it out.
    pub fn join_room_at(&self, address: RoomAddress) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let target = RoomOrAliasId::parse(&address.target)?;
            if let Some(room) = joined_room(&client, &target) {
                return Ok(room.room_id().to_string());
            }
            let via = servers_of(&address);
            let room = match crate::other_servers::join(&client, &target, &via).await {
                Ok(room) => room,
                Err(err) => {
                    warn!("joining {target} failed: {err:#}");
                    let refusal = JoinRefusal::of(&err);
                    // The join rule, if the server will tell, says why.
                    let access = if refusal.may_be_the_rule() {
                        client
                            .get_room_preview(&target, via)
                            .await
                            .ok()
                            .and_then(|preview| preview.join_rule)
                            .map(|rule| JoinAccess::from_summary(&rule))
                    } else {
                        None
                    };
                    if refusal.may_ask(access) {
                        let asked = has_asked(&client, &target).await;
                        return Err(AskFirst { asked }.into());
                    }
                    bail!(refusal.message(access));
                }
            };
            wait_for_room(&client, room.room_id(), false).await;
            core.emit_room_state(&client).await;
            Ok(room.room_id().to_string())
        })
    }

    /// Asks the members of the room at `address` for an invite ("knocks"),
    /// where a join says [`AskFirst`].
    pub fn ask_to_join(&self, address: RoomAddress, reason: Option<String>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let target = RoomOrAliasId::parse(&address.target)?;
            let via = servers_of(&address);
            if let Err(err) = client.knock(target.clone(), reason, via).await {
                warn!("asking to join {target} failed: {err:#}");
                let refusal = JoinRefusal::of(&err);
                bail!(refusal.message(None));
            }
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// What to warn about before leaving `room_id`. Loads the member list.
    pub fn leave_check(&self, room_id: String) -> CoreFuture<Option<LeaveWarning>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let members = room
                .members(RoomMemberships::ACTIVE)
                .await
                .map_err(crate::tasks::error)?;
            let levels = room.power_levels_or_default().await;
            let own = room.own_user_id();
            let facts = LeaveFacts {
                access: JoinAccess::from_join_rule(room.join_rule().as_ref()),
                own_power_level: power_level(levels.for_user(own)),
                invite_level: levels.invite.into(),
                others: members
                    .iter()
                    .filter(|member| member.user_id() != own)
                    .map(|member| OtherMember {
                        power_level: power_level(member.power_level()),
                        invited: *member.membership()
                            == matrix_sdk::ruma::events::room::member::MembershipState::Invite,
                    })
                    .collect(),
            };
            Ok(leave_warning(&facts))
        })
    }

    /// Leaves a room, and its call if we are in it.
    pub fn leave_room(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let options_room = core.is_own_options_room(&room);
            core.leave_call_in(&room_id).await;
            room.leave()
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not leave the room."))?;
            // Left on purpose: no device joins it by itself again.
            if options_room
                && let Err(err) =
                    super::options_rooms::remember_left(&core, &client, &room_id).await
            {
                tracing::warn!("remembering the left options room failed: {err:#}");
            }
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// Adds or removes the `m.favourite` tag. The room list follows with the
    /// sync that carries the tag back, as for a change made elsewhere.
    pub fn set_favourite(&self, room_id: String, favourite: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            room.set_is_favourite(favourite, None)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not change the favourites."))?;
            Ok(())
        })
    }

    /// Removes a left room from the account, history included.
    pub fn forget_room(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            room.forget()
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not forget the room."))?;
            core.forget_packs(&client, room.room_id()).await;
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// Whether the user may list rooms in the space.
    pub fn can_add_to_space(&self, space_id: String) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let space = find_room(&client, &space_id)?;
            Ok(may_add_children(&space).await)
        })
    }

    /// The room versions the server offers for new rooms.
    pub fn room_versions(&self) -> CoreFuture<RoomVersions> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let versions = client
                .homeserver_capabilities()
                .room_versions()
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not ask for the room versions"))?;
            let mut available: Vec<String> =
                versions.available.keys().map(ToString::to_string).collect();
            sort_versions(&mut available);
            Ok(RoomVersions {
                default: versions.default.to_string(),
                available,
            })
        })
    }

    /// Whether `#local_part:server` on the own server is still free.
    pub fn alias_available(&self, local_part: String) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let server = client.user_id().context("not logged in")?.server_name();
            let local =
                alias_local_part(&local_part, server.as_str()).map_err(|err| anyhow!(err))?;
            let alias = RoomAliasId::parse(format!("#{local}:{server}"))?;
            client
                .is_room_alias_available(&alias)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not check the address"))
        })
    }

    pub fn create_room(&self, new: NewRoom) -> CoreFuture<CreatedRoom> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let server = client
                .user_id()
                .context("not logged in")?
                .server_name()
                .to_owned();
            let name = new.name.trim();
            if name.is_empty() {
                bail!(diddy_i18n::t!("Give the room a name."));
            }
            let public = new.access == RoomAccess::Public;
            let typed = new.alias.trim().replace(' ', "-");
            let alias = if public && !typed.trim_start_matches('#').is_empty() {
                Some(alias_local_part(&typed, server.as_str()).map_err(|err| anyhow!(err))?)
            } else {
                None
            };
            let version = new
                .options
                .version
                .as_deref()
                .map(RoomVersionId::try_from)
                .transpose()
                .context(diddy_i18n::t!("That is not a room version."))?;
            let space = match &new.space_id {
                Some(id) => Some(find_room(&client, id)?),
                None => None,
            };
            let mut space_error = None;
            let space = match space {
                Some(space) if !may_add_children(&space).await => {
                    space_error =
                        Some(t!("You are not allowed to add rooms to this space.").into());
                    None
                }
                space => space,
            };

            let mut initial_state = Vec::new();
            if !public && new.encrypted {
                initial_state.push(
                    InitialStateEvent::with_empty_state_key(
                        RoomEncryptionEventContent::with_recommended_defaults(),
                    )
                    .to_raw_any(),
                );
            }
            if new.voice {
                initial_state.push(crate::voice_room::call_state()?);
            }
            if let Some(space) = &space {
                let mut parent = SpaceParentEventContent::new(vec![server.clone()]);
                parent.canonical = true;
                initial_state
                    .push(InitialStateEvent::new(space.room_id().to_owned(), parent).to_raw_any());
            }
            let rules = join_rules(new.access, new.space_id.as_deref(), new.options.knock);
            initial_state.push(
                Raw::new(&json!({
                    "type": "m.room.join_rules",
                    "state_key": "",
                    "content": rules,
                }))?
                .cast_unchecked(),
            );
            let preset = if public {
                create_room::v3::RoomPreset::PublicChat
            } else {
                create_room::v3::RoomPreset::PrivateChat
            };
            let topic = Some(new.topic.trim().to_owned()).filter(|topic| !topic.is_empty());
            let request = assign!(create_room::v3::Request::new(), {
                name: Some(name.to_owned()),
                topic: topic,
                preset: Some(preset),
                room_alias_name: alias,
                initial_state: initial_state,
                // In a room made for calls everybody may call.
                power_level_content_override: Some(
                    call_power_levels(&client, public && !new.voice, version.as_ref()).await?,
                ),
                creation_content: creation_content(
                    new.voice.then_some(crate::room_state::CALL_ROOM_TYPE),
                    &new.options,
                )
                .map(|content| Raw::new(&content).map(Raw::cast_unchecked))
                .transpose()?,
                room_version: version,
            });
            let room = match client.create_room(request).await {
                Ok(room) => room,
                Err(err) if err.client_api_error_kind() == Some(&ErrorKind::RoomInUse) => {
                    bail!(diddy_i18n::t!("That address is already taken."))
                }
                Err(err) => {
                    return Err(crate::tasks::error(err)
                        .context(diddy_i18n::t!("Could not create the room.")));
                }
            };

            // The room exists from here on, so a failure is only reported.
            if let Some(space) = space
                && let Err(err) = space
                    .send_state_event_for_key(
                        room.room_id(),
                        SpaceChildEventContent::new(vec![server]),
                    )
                    .await
            {
                warn!("adding the room to the space failed: {err:#}");
                space_error = Some(diddy_i18n::t!(
                    "Could not add the room to the space: {{error}}",
                    error = err
                ));
            }
            wait_for_room(&client, room.room_id(), false).await;
            core.emit_room_state(&client).await;
            Ok(CreatedRoom {
                room_id: room.room_id().to_string(),
                space_error,
            })
        })
    }

    pub fn invite_user(&self, room_id: String, user_id: String) -> CoreFuture<()> {
        self.invite_user_with_reason(room_id, user_id, None)
    }

    /// Invites `user_id`; the reason, if any, goes in the invite.
    pub fn invite_user_with_reason(
        &self,
        room_id: String,
        user_id: String,
        reason: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let user_id = UserId::parse(user_id.trim()).map_err(|_| {
                anyhow!(diddy_i18n::t!(
                    "That is not a valid Matrix ID, e.g. @alice:example.org."
                ))
            })?;
            let reason = reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty());
            super::slash::apply(
                &room,
                crate::moderation::ModerationAction::Invite,
                user_id.as_str(),
                reason,
            )
            .await
            .map_err(crate::tasks::error)
            .context(diddy_i18n::t!("Could not send the invite"))?;
            core.reload_members(&room_id);
            Ok(())
        })
    }

    /// People of the homeserver's user directory matching `term`, for the
    /// suggestions of the invite dialog.
    pub fn search_users(&self, term: String) -> CoreFuture<Vec<crate::UserSuggestion>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let response = client
                .search_users(&term, crate::user_directory::SUGGESTIONS)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not search the user directory"))?;
            Ok(response
                .results
                .into_iter()
                .map(|user| crate::UserSuggestion {
                    user_id: user.user_id.to_string(),
                    display_name: crate::visible_text::clean_name(user.display_name.as_deref()),
                    avatar_url: user.avatar_url.map(|uri| uri.to_string()),
                })
                .collect())
        })
    }
}

/// The power levels of a new room that let everybody in it call.
async fn call_power_levels(
    client: &Client,
    public: bool,
    chosen: Option<&RoomVersionId>,
) -> Result<Raw<RoomPowerLevelsContentOverride>> {
    // Not knowing the version only matters for who may upgrade the room.
    let version = match chosen {
        Some(version) => Some(version.clone()),
        None => client
            .homeserver_capabilities()
            .room_versions()
            .await
            .inspect_err(|err| warn!("reading the default room version failed: {err}"))
            .ok()
            .map(|versions| versions.default),
    };
    let levels = assign!(RoomPowerLevelsContentOverride::new(), {
        events: new_room_event_levels(public, version.as_ref()),
    });
    Ok(Raw::new(&levels)?)
}

/// An error if nobody is called `user_id`: only people who exist are invited
/// (#425). Whom the store has in a room of ours, or whose name the server told
/// a moment ago, is not looked up: that takes the server they are on, which can
/// be slow or gone.
pub(super) async fn check_exists(core: &Core, client: &Client, user_id: &UserId) -> Result<()> {
    if core.inner.profiles.has_shown(user_id.as_str()) || shares_a_room(client, user_id).await {
        return Ok(());
    }
    let lookup = crate::other_servers::profile(client, user_id).await;
    let kind = lookup
        .as_ref()
        .err()
        .and_then(|err| err.client_api_error_kind());
    if let Some(message) = crate::direct::unknown_user_error(kind, user_id.as_str()) {
        bail!(message);
    }
    if let Err(err) = &lookup {
        warn!(%user_id, "profile lookup before creating a chat failed: {err:#}");
    }
    Ok(())
}

/// Whether the store has `user_id` in a room the user is in. An invite does not
/// count: that can go to an ID nobody has.
async fn shares_a_room(client: &Client, user_id: &UserId) -> bool {
    let memberships = joined_memberships(client, &[user_id.to_owned()]).await;
    rooms_joined_by(&memberships, user_id).next().is_some()
}

/// A new direct chat with `users`: what [`Client::create_dm`] sends, plus
/// the power levels for calls, encrypted unless the user chose otherwise.
/// Nothing is created if `allowed` says no.
pub(super) async fn create_dm(
    client: &Client,
    users: Vec<OwnedUserId>,
    encrypted: bool,
    allowed: impl Future<Output = Result<()>>,
) -> Result<Room> {
    let (allowed, levels) = tokio::join!(allowed, call_power_levels(client, false, None));
    allowed?;
    let encryption = InitialStateEvent::with_empty_state_key(
        RoomEncryptionEventContent::with_recommended_defaults(),
    )
    .to_raw_any();
    let request = assign!(create_room::v3::Request::new(), {
        invite: users,
        is_direct: true,
        preset: Some(create_room::v3::RoomPreset::TrustedPrivateChat),
        initial_state: if encrypted { vec![encryption] } else { Vec::new() },
        power_level_content_override: Some(levels?),
    });
    client.create_room(request).await.map_err(|err| {
        if let Some(ErrorKind::LimitExceeded(data)) = err.client_api_error_kind() {
            let wait = match data.retry_after {
                Some(RetryAfter::Delay(delay)) => Some(delay),
                Some(RetryAfter::DateTime(until)) => until.duration_since(SystemTime::now()).ok(),
                None => None,
            };
            return anyhow!(rate_limited_message(wait));
        }
        crate::tasks::error(err).context(diddy_i18n::t!("Could not create the chat."))
    })
}

pub(super) fn find_room(client: &Client, room_id: &str) -> Result<Room> {
    let room_id = RoomId::parse(room_id)?;
    client.get_room(&room_id).context("unknown room")
}

/// The servers `address` names to reach the room through.
fn servers_of(address: &RoomAddress) -> Vec<OwnedServerName> {
    address
        .via
        .iter()
        .filter_map(|server| OwnedServerName::try_from(server.as_str()).ok())
        .collect()
}

/// Whether the user has already asked to join the room and got no answer.
async fn has_asked(client: &Client, target: &RoomOrAliasId) -> bool {
    let room_id = match <&RoomId>::try_from(target) {
        Ok(room_id) => room_id.to_owned(),
        Err(alias) => match client.resolve_room_alias(alias).await {
            Ok(response) => response.room_id,
            Err(_) => return false,
        },
    };
    client
        .get_room(&room_id)
        .is_some_and(|room| room.state() == RoomState::Knocked)
}

fn joined_room(client: &Client, target: &RoomOrAliasId) -> Option<Room> {
    client.joined_rooms().into_iter().find(|room| {
        is_called(
            target,
            room.room_id(),
            room.canonical_alias().as_deref(),
            &room.alt_aliases(),
        )
    })
}

/// Whether `target` is the room's ID, its main address or another one published
/// in it.
fn is_called(
    target: &RoomOrAliasId,
    room_id: &RoomId,
    main: Option<&RoomAliasId>,
    others: &[OwnedRoomAliasId],
) -> bool {
    target.as_str() == room_id.as_str()
        || main
            .into_iter()
            .chain(others.iter().map(|alias| &**alias))
            .any(|alias| alias.as_str() == target.as_str())
}

pub(super) async fn may_add_children(space: &Room) -> bool {
    space
        .power_levels_or_default()
        .await
        .user_can_send_state(space.own_user_id(), StateEventType::SpaceChild)
}

pub(super) fn power_level(level: UserPowerLevel) -> i64 {
    match level {
        UserPowerLevel::Int(level) => level.into(),
        // Room creators; the enum is non-exhaustive.
        _ => CREATOR_POWER,
    }
}

/// Waits until sync has described a room we just entered, so that its name is
/// known and spaces are not mistaken for rooms. For a `direct` chat it also
/// waits until the room is marked as one, which the SDK does through account
/// data that has to come back from the server. Gives up quietly: the room then
/// fills in with a later sync.
pub(crate) async fn wait_for_room(client: &Client, room_id: &RoomId, direct: bool) {
    let described = async {
        while !client.get_room(room_id).is_some_and(|room| {
            room.create_content().is_some() && (!direct || room.direct_targets_length() > 0)
        }) {
            crate::tasks::time::sleep(SYNC_POLL).await;
        }
    };
    let _ = crate::tasks::time::timeout(SYNC_WAIT, described).await;
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{owned_room_alias_id, room_alias_id, room_id};

    use super::*;
    use crate::service::test_homeserver::{BOT, Homeserver, sign_in};

    /// The server of somebody new can take seconds to answer, and is only asked
    /// because an ID may have been typed wrong.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_a_stranger_is_looked_up_before_a_chat() {
        let (homeserver, server, _dir, core, events) = Homeserver::start("!room:x.org").await;
        sign_in(&homeserver, &core, &server, &events).await;
        // This homeserver has nobody's profile and creates no rooms, so the
        // error tells how far it went.
        let error = async |user: &str| {
            let chat = core.start_dm(user.to_owned()).await;
            chat.unwrap_err().to_string()
        };
        assert_eq!(error(BOT).await, "Could not create the chat.");
        assert_eq!(
            error("@nobody:x.org").await,
            "User not found: @nobody:x.org. Check the ID and try again."
        );
        let requests = server.received_requests().await.unwrap();
        let creations = requests
            .iter()
            .filter(|request| request.url.path().ends_with("/createRoom"));
        assert_eq!(creations.count(), 1);
    }

    #[test]
    fn a_room_goes_by_its_id_and_every_address_published_in_it() {
        let is_called = |target: &str| {
            is_called(
                <&RoomOrAliasId>::try_from(target).unwrap(),
                room_id!("!r:a.org"),
                Some(room_alias_id!("#main:a.org")),
                &[owned_room_alias_id!("#old:a.org")],
            )
        };
        for target in ["!r:a.org", "#main:a.org", "#old:a.org"] {
            assert!(is_called(target), "{target}");
        }
        for target in ["!r:b.org", "#main:b.org", "#other:a.org"] {
            assert!(!is_called(target), "{target}");
        }
    }
}
