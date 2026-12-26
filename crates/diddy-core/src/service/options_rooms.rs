//! Options rooms across devices and spaces (see [`crate::options_rooms`]):
//! reads the account's room lists, joins the options room of every joined
//! space and creates one, once, in the user's own spaces.

use web_time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use matrix_sdk::ruma::api::client::space::get_hierarchy;
use matrix_sdk::ruma::events::{
    AnyGlobalAccountDataEventContent, AnyInitialStateEvent, StateEventType,
};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{OwnedRoomOrAliasId, OwnedServerName, RoomId, UInt};
use matrix_sdk::{Client, Room, RoomState};
use serde_json::{Value, json};
use tracing::{debug, info, warn};

use super::profiles::options_room_request;
use super::space_survey::Surveyed;
use super::{Core, CoreFuture};
use crate::events::CoreEvent;
use crate::options_rooms::{
    AUTO_CREATED_EVENT, AutoCreateFacts, AutoCreatedEntry, Membership, ROOM_LISTS_EVENT, RoomLists,
    SpaceRoom, auto_created_content, has_diddy_room, join_via, options_room_to_join,
    parse_auto_created, should_auto_create,
};
use crate::profile::{self, OPTIONS_ROOM_NAME};
use crate::space_survey::OpenChild;

const MAX_PAGES: usize = 5;
const PAGE_SIZE: u32 = 50;

/// What one run of [`Core::options_rooms_upkeep`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionsUpkeep {
    /// Options rooms of spaces that were joined.
    pub joined: Vec<String>,
    /// Options rooms that were created, by space.
    pub created: Vec<(String, String)>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

async fn account_data(client: &Client, event_type: &str) -> Result<Option<Value>> {
    let raw = client
        .account()
        .fetch_account_data(event_type.into())
        .await
        .map_err(crate::tasks::error)?;
    Ok(raw.and_then(|raw| serde_json::from_str(raw.json().get()).ok()))
}

async fn set_account_data(client: &Client, event_type: &str, content: &Value) -> Result<()> {
    let raw = Raw::<AnyGlobalAccountDataEventContent>::from_json_string(content.to_string())?;
    client
        .account()
        .set_account_data_raw(event_type.into(), raw)
        .await
        .map_err(crate::tasks::error)?;
    Ok(())
}

/// The account's room lists; empty when it has none.
pub(super) async fn room_lists(client: &Client) -> Result<RoomLists> {
    Ok(account_data(client, ROOM_LISTS_EVENT)
        .await?
        .and_then(|content| RoomLists::parse(&content))
        .unwrap_or_default())
}

/// Remembers that the user left `room_id`, an options room, on purpose:
/// no device joins it by itself again.
pub(super) async fn remember_left(core: &Core, client: &Client, room_id: &str) -> Result<()> {
    let room_id = room_id.to_owned();
    let leave = move |content: &Value| {
        let lists = RoomLists::parse(content).unwrap_or_default();
        Ok(lists.after_leaving(&room_id).map(|next| next.to_json()))
    };
    core.change_account_list(client, ROOM_LISTS_EVENT, leave)
        .await?;
    Ok(())
}

/// The rooms below a space, up to [`MAX_PAGES`] pages. `complete` is false
/// when there were more.
async fn space_rooms(client: &Client, space_id: &RoomId) -> Result<(Vec<SpaceRoom>, bool)> {
    let mut chunks = Vec::new();
    let mut from = None;
    let mut complete = false;
    for _ in 0..MAX_PAGES {
        let mut request = get_hierarchy::v1::Request::new(space_id.to_owned());
        request.limit = Some(UInt::from(PAGE_SIZE));
        request.from = from.take();
        let response = client.send(request).await.map_err(crate::tasks::error)?;
        chunks.extend(response.rooms);
        from = response.next_batch;
        if from.is_none() {
            complete = true;
            break;
        }
    }
    let mut via = std::collections::HashMap::new();
    for chunk in &chunks {
        for child in &chunk.children_state {
            if let Ok(child) = child.deserialize() {
                let servers: Vec<String> =
                    child.content.via.iter().map(ToString::to_string).collect();
                via.insert(child.state_key.to_string(), servers);
            }
        }
    }
    let rooms = chunks
        .iter()
        .map(|chunk| {
            let room_id = chunk.summary.room_id.to_string();
            SpaceRoom {
                via: via.get(&room_id).cloned().unwrap_or_default(),
                room_id,
                name: chunk.summary.name.clone(),
                topic: chunk.summary.topic.clone(),
            }
        })
        .collect();
    Ok((rooms, complete))
}

fn membership(client: &Client, room_id: &str) -> Membership {
    let state = RoomId::parse(room_id)
        .ok()
        .and_then(|id| client.get_room(&id))
        .map(|room| room.state());
    match state {
        Some(RoomState::Joined) => Membership::Joined,
        Some(RoomState::Banned) => Membership::Banned,
        _ => Membership::Outside,
    }
}

fn joined_spaces(client: &Client) -> Vec<Room> {
    client
        .joined_rooms()
        .into_iter()
        .filter(|room| room.is_space())
        .collect()
}

/// The children of a space that need no look for an options room to join:
/// the user is in them, banned from them or left them on purpose.
fn settled(left: &[String]) -> impl Fn(&str, Option<RoomState>) -> bool {
    |id, state| {
        matches!(state, Some(RoomState::Joined | RoomState::Banned))
            || left.iter().any(|known| known == id)
    }
}

/// [`space_rooms`], kept for the next look.
async fn ask_about(
    surveyed: &mut Surveyed,
    client: &Client,
    space_id: &RoomId,
    asked: &[OpenChild],
) -> Result<(Vec<SpaceRoom>, bool)> {
    let (rooms, complete) = space_rooms(client, space_id).await?;
    let listed = rooms.iter().map(|room| {
        (
            room.room_id.as_str(),
            room.name.as_deref(),
            room.topic.as_deref(),
        )
    });
    surveyed.answered(client, space_id, asked, listed).await;
    Ok((rooms, complete))
}

/// Joins the options room of `space`, if it has one the user is not in.
async fn join_options_room_of(
    core: &Core,
    client: &Client,
    space: &Room,
    left: &[String],
) -> Result<Option<String>> {
    let room = {
        let mut surveyed = core.inner.space_survey.lock().await;
        let wanted = |id: &str| {
            membership(client, id) == Membership::Outside && !left.iter().any(|l| l == id)
        };
        let Some(asked) = surveyed
            .question(client, space, settled(left), wanted)
            .await
        else {
            return Ok(None);
        };
        let (rooms, _) = ask_about(&mut surveyed, client, space.room_id(), &asked).await?;
        let found = options_room_to_join(
            &rooms,
            space.room_id().as_str(),
            |id| {
                if surveyed.is_joined(client, id) {
                    Membership::Joined
                } else {
                    membership(client, id)
                }
            },
            left,
        );
        found.cloned()
    };
    let Some(room) = room else {
        return Ok(None);
    };
    let target = OwnedRoomOrAliasId::try_from(room.room_id.as_str())?;
    let via: Vec<OwnedServerName> = join_via(&room)
        .iter()
        .filter_map(|server| OwnedServerName::try_from(server.as_str()).ok())
        .collect();
    client
        .join_room_by_id_or_alias(&target, &via)
        .await
        .map_err(crate::tasks::error)?;
    info!(space = %space.room_id(), room = %room.room_id, "joined the options room of a space");
    Ok(Some(room.room_id.clone()))
}

/// `createOptionsRoomIfMissing`: the options room of a space the user made,
/// once. Returns the new room.
async fn create_options_room_if_missing(
    core: &Core,
    client: &Client,
    space: &Room,
    left: &[String],
) -> Result<Option<String>> {
    let own = client.user_id().context("not logged in")?;
    let space_id = space.room_id().to_string();
    let levels = space.power_levels_or_default().await;
    let mut facts = AutoCreateFacts {
        is_creator: space
            .creators()
            .unwrap_or_default()
            .iter()
            .any(|creator| creator == own),
        can_add_rooms: levels.user_can_send_state(own, StateEventType::SpaceChild),
        joined_members: space.joined_members_count(),
        claimed: false,
        has_diddy_room: Some(false),
    };
    // What this device knows first: only a space that may get a room costs
    // requests.
    if !should_auto_create(facts) {
        return Ok(None);
    }
    // A cached hierarchy can omit a newly linked room. A known child is
    // enough to rule out creation. A room in another space is not: each
    // restricted room has its own membership boundary.
    if crate::room_state::space_children(space)
        .await
        .iter()
        .any(|child| {
            RoomId::parse(&child.id)
                .ok()
                .and_then(|id| client.get_room(&id))
                .is_some_and(|room| core.is_own_options_room(&room))
        })
    {
        return Ok(None);
    }
    if core
        .inner
        .space_survey
        .lock()
        .await
        .lists_diddy_room(client, space, settled(left))
        .await
    {
        return Ok(None);
    }
    let claims = parse_auto_created(
        &account_data(client, AUTO_CREATED_EVENT)
            .await?
            .unwrap_or(Value::Null),
    );
    facts.claimed = claims.contains_key(&space_id);
    if !should_auto_create(facts) {
        return Ok(None);
    }
    let listing = {
        let mut surveyed = core.inner.space_survey.lock().await;
        // A room is only made on a fresh answer, whatever an earlier one said.
        let asked = surveyed.snapshot(client, space, settled(left)).await;
        ask_about(&mut surveyed, client, space.room_id(), &asked).await
    };
    facts.has_diddy_room = match listing {
        Ok((rooms, complete)) => {
            let found = has_diddy_room(&rooms, &space_id);
            (found || complete).then_some(found)
        }
        Err(err) => {
            debug!("listing the space {space_id} failed: {err:#}");
            None
        }
    };
    // Read again: another device may have claimed the space meanwhile.
    let claims = parse_auto_created(
        &account_data(client, AUTO_CREATED_EVENT)
            .await?
            .unwrap_or(Value::Null),
    );
    facts.claimed = claims.contains_key(&space_id);
    if !should_auto_create(facts) {
        return Ok(None);
    }

    // Claimed before the room exists: no other device or later run makes
    // another one.
    let at = now_ms();
    set_account_data(
        client,
        AUTO_CREATED_EVENT,
        &auto_created_content(&claims, &space_id, AutoCreatedEntry { at, room_id: None }),
    )
    .await?;
    let server = own.server_name().to_string();
    let mut request = options_room_request(OPTIONS_ROOM_NAME)?;
    for event in [
        json!({
            "type": "m.space.parent",
            "state_key": space_id,
            "content": { "via": [server], "canonical": true },
        }),
        json!({
            "type": "m.room.join_rules",
            "state_key": "",
            "content": {
                "join_rule": "restricted",
                "allow": [{ "type": "m.room_membership", "room_id": space_id }],
            },
        }),
    ] {
        request
            .initial_state
            .push(Raw::<AnyInitialStateEvent>::from_json_string(
                event.to_string(),
            )?);
    }
    let room = client
        .create_room(request)
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!(
            "Could not create the options room of the space."
        ))?;
    let room_id = room.room_id().to_string();
    info!(space = %space_id, room = %room_id, "created the options room of a space");
    // The room works without the child entry, so this may fail.
    if let Err(err) = space
        .send_state_event_raw(
            "m.space.child",
            &room_id,
            json!({ "via": [server], "suggested": false }),
        )
        .await
    {
        warn!("adding the options room to the space failed: {err:#}");
    }
    let latest = parse_auto_created(
        &account_data(client, AUTO_CREATED_EVENT)
            .await?
            .unwrap_or(Value::Null),
    );
    let entry = AutoCreatedEntry {
        at,
        room_id: Some(room_id.clone()),
    };
    if let Err(err) = set_account_data(
        client,
        AUTO_CREATED_EVENT,
        &auto_created_content(&latest, &space_id, entry),
    )
    .await
    {
        debug!("noting the new options room failed: {err:#}");
    }
    Ok(Some(room_id))
}

impl Core {
    /// One run of the options room upkeep (`autoJoin.ts`): takes the
    /// account's room lists, joins the options room of every joined space
    /// and, with `create`, makes one in the user's own spaces that have none.
    /// A failing space is tried again on the next run.
    pub fn options_rooms_upkeep(&self, create: bool) -> CoreFuture<OptionsUpkeep> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let lists = room_lists(&client).await?;
            core.inner.profiles.set_light_rooms(lists.light_rooms());
            let mut done = OptionsUpkeep::default();
            let spaces = joined_spaces(&client);
            for space in &spaces {
                match join_options_room_of(&core, &client, space, &lists.left).await {
                    Ok(Some(room_id)) => {
                        core.emit(CoreEvent::OptionsRoomJoined {
                            room_id: room_id.clone(),
                            space_name: space.name().unwrap_or_default(),
                        });
                        done.joined.push(room_id);
                    }
                    Ok(None) => {}
                    Err(err) => debug!(
                        "joining the options room of {} failed: {err:#}",
                        space.room_id()
                    ),
                }
            }
            if create {
                for space in &spaces {
                    match create_options_room_if_missing(&core, &client, space, &lists.left).await {
                        Ok(Some(room_id)) => {
                            done.created.push((space.room_id().to_string(), room_id))
                        }
                        Ok(None) => {}
                        Err(err) => warn!(
                            "creating the options room of {} failed: {err:#}",
                            space.room_id()
                        ),
                    }
                }
            }
            core.inner
                .space_survey
                .lock()
                .await
                .save(&client, &spaces)
                .await;
            if !done.joined.is_empty() || !done.created.is_empty() {
                core.emit_room_state(&client).await;
            }
            Ok(done)
        })
    }

    /// Whether `room_id` is an options room of the user's: named or tagged
    /// like one, or used as one in message mode.
    pub(super) fn is_own_options_room(&self, room: &Room) -> bool {
        profile::is_options_room(room.name().as_deref(), room.topic().as_deref())
            || self
                .inner
                .profiles
                .light_rooms()
                .iter()
                .any(|id| id == room.room_id().as_str())
    }
}
