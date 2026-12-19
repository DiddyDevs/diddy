//! "Join All Rooms" and "Auto-Join Rooms" of a space's menu, as the previous
//! client has them (`utils/spaceJoin.ts`): the whole tree of a space from the
//! server's `/hierarchy`, the rooms in it the user may join on their own, and
//! joining them.

use std::collections::HashSet;

use anyhow::{Result, anyhow};
use matrix_sdk::ruma::api::client::space::{SpaceHierarchyRoomsChunk, get_hierarchy};
use matrix_sdk::ruma::room::{JoinRuleSummary, RoomType};
use matrix_sdk::ruma::{OwnedRoomOrAliasId, OwnedServerName, RoomId, UInt};
use matrix_sdk::{Client, RoomState};
use tracing::warn;

use crate::service::{Core, CoreFuture};

/// Pages of `/hierarchy` read at most, and rooms per page, as the previous
/// client reads them.
const MAX_PAGES: usize = 40;
const PAGE_SIZE: u32 = 50;

/// A room or sub-space somewhere below a space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HierarchyRoom {
    pub room_id: String,
    pub is_space: bool,
    /// A member of the space may join it without an invite: its join rule is
    /// public, restricted or knock-restricted.
    pub open: bool,
    /// Servers to join through, from the `m.space.child` event that lists it.
    pub via: Vec<String>,
}

/// Where the user stands in a room of the hierarchy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Joined,
    Banned,
    /// Not in it: never was, left, invited or knocking.
    Outside,
}

/// The rooms "Join All Rooms" joins: open ones the user is outside of,
/// sub-spaces first, so the restricted rooms inside them can be joined next.
pub fn joinable(
    rooms: &[HierarchyRoom],
    standing: impl Fn(&str) -> Standing,
) -> Vec<&HierarchyRoom> {
    let mut joinable: Vec<&HierarchyRoom> = rooms
        .iter()
        .filter(|room| room.open && standing(&room.room_id) == Standing::Outside)
        .collect();
    // Stable: otherwise the space's order stays.
    joinable.sort_by_key(|room| !room.is_space);
    joinable
}

/// Rooms of the space that auto-join has not seen before. Turning auto-join
/// on joins everything; afterwards only rooms that are new to the space, so
/// a room the user left on purpose is not pulled back in.
pub fn unseen<'a>(rooms: &'a [HierarchyRoom], seen: &[String]) -> Vec<&'a HierarchyRoom> {
    let seen: HashSet<&str> = seen.iter().map(String::as_str).collect();
    rooms
        .iter()
        .filter(|room| !seen.contains(room.room_id.as_str()))
        .collect()
}

/// What auto-join remembers as seen after a run: every room listed now,
/// except the ones it failed to join, which get another try next time.
pub fn seen_after(rooms: &[HierarchyRoom], failed: &[String]) -> Vec<String> {
    let failed: HashSet<&str> = failed.iter().map(String::as_str).collect();
    rooms
        .iter()
        .map(|room| room.room_id.clone())
        .filter(|id| !failed.contains(id.as_str()))
        .collect()
}

/// What joining a set of rooms did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JoinOutcome {
    pub joined: Vec<String>,
    pub failed: Vec<String>,
}

/// What "Join All Rooms" did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinAll {
    /// There was nothing left to join.
    AlreadyJoined,
    Joined(JoinOutcome),
}

/// The rooms of all pages of `/hierarchy`. A room's `via` comes from the
/// `m.space.child` event of its parent, which may be on another page.
fn hierarchy_rooms(chunks: &[SpaceHierarchyRoomsChunk]) -> Vec<HierarchyRoom> {
    let mut via = std::collections::HashMap::new();
    for room in chunks {
        for child in &room.children_state {
            let Ok(child) = child.deserialize() else {
                continue;
            };
            let servers: Vec<String> = child.content.via.iter().map(ToString::to_string).collect();
            if !servers.is_empty() {
                via.insert(child.state_key.to_string(), servers);
            }
        }
    }
    chunks
        .iter()
        .map(|room| {
            let summary = &room.summary;
            let room_id = summary.room_id.to_string();
            HierarchyRoom {
                via: via.get(&room_id).cloned().unwrap_or_default(),
                room_id,
                is_space: summary.room_type == Some(RoomType::Space),
                open: matches!(
                    summary.join_rule,
                    JoinRuleSummary::Public
                        | JoinRuleSummary::Restricted(_)
                        | JoinRuleSummary::KnockRestricted(_)
                ),
            }
        })
        .collect()
}

/// Every room and sub-space below `space_id`, all levels and pages, without
/// the space itself.
async fn space_rooms(client: &Client, space_id: &RoomId) -> Result<Vec<HierarchyRoom>> {
    let mut chunks = Vec::new();
    let mut from = None;
    for _ in 0..MAX_PAGES {
        let mut request = get_hierarchy::v1::Request::new(space_id.to_owned());
        request.limit = Some(UInt::from(PAGE_SIZE));
        request.from = from.take();
        let response = client.send(request).await.map_err(|err| {
            warn!("listing the space {space_id} failed: {err:#}");
            anyhow!("Could not load the rooms of this space.")
        })?;
        chunks.extend(response.rooms);
        from = response.next_batch;
        if from.is_none() {
            break;
        }
    }
    let mut rooms = hierarchy_rooms(&chunks);
    rooms.retain(|room| room.room_id != space_id.as_str());
    Ok(rooms)
}

fn standing(client: &Client, room_id: &str) -> Standing {
    let state = RoomId::parse(room_id)
        .ok()
        .and_then(|id| client.get_room(&id))
        .map(|room| room.state());
    match state {
        Some(RoomState::Joined) => Standing::Joined,
        Some(RoomState::Banned) => Standing::Banned,
        _ => Standing::Outside,
    }
}

/// Joins `rooms` one by one. A room can become joinable once the sub-space
/// it is restricted to was joined, so failures get a second try.
async fn join_rooms(client: &Client, rooms: &[&HierarchyRoom]) -> JoinOutcome {
    async fn attempt(client: &Client, room: &HierarchyRoom) -> bool {
        let Ok(target) = OwnedRoomOrAliasId::try_from(room.room_id.as_str()) else {
            return false;
        };
        let via: Vec<OwnedServerName> = room
            .via
            .iter()
            .filter_map(|server| OwnedServerName::try_from(server.as_str()).ok())
            .collect();
        match client.join_room_by_id_or_alias(&target, &via).await {
            Ok(_) => true,
            Err(err) => {
                warn!("joining {} failed: {err:#}", room.room_id);
                false
            }
        }
    }

    let mut outcome = JoinOutcome::default();
    let mut retry = Vec::new();
    for &room in rooms {
        if attempt(client, room).await {
            outcome.joined.push(room.room_id.clone());
        } else {
            retry.push(room);
        }
    }
    for room in retry {
        if attempt(client, room).await {
            outcome.joined.push(room.room_id.clone());
        } else {
            outcome.failed.push(room.room_id.clone());
        }
    }
    outcome
}

impl Core {
    /// "Join All Rooms": joins every room below `space_id` that the user may
    /// join without an invite.
    pub fn join_all_space_rooms(&self, space_id: String) -> CoreFuture<JoinAll> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let space_id = RoomId::parse(&space_id)?;
            let rooms = space_rooms(&client, &space_id).await?;
            let joinable = joinable(&rooms, |id| standing(&client, id));
            if joinable.is_empty() {
                return Ok(JoinAll::AlreadyJoined);
            }
            let outcome = join_rooms(&client, &joinable).await;
            core.emit_room_state(&client).await;
            Ok(JoinAll::Joined(outcome))
        })
    }

    /// One run of auto-join for `space_id`: joins the rooms below it that are
    /// not in `seen` (see [`unseen`]) and returns what to remember as seen
    /// next time. `None` if the user is not in the space (any more).
    pub fn auto_join_space(
        &self,
        space_id: String,
        seen: Vec<String>,
    ) -> CoreFuture<Option<Vec<String>>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            if standing(&client, &space_id) != Standing::Joined {
                return Ok(None);
            }
            let space_id = RoomId::parse(&space_id)?;
            let rooms = space_rooms(&client, &space_id).await?;
            let fresh: Vec<HierarchyRoom> = unseen(&rooms, &seen).into_iter().cloned().collect();
            let joinable = joinable(&fresh, |id| standing(&client, id));
            let outcome = join_rooms(&client, &joinable).await;
            if !outcome.joined.is_empty() {
                core.emit_room_state(&client).await;
            }
            Ok(Some(seen_after(&rooms, &outcome.failed)))
        })
    }

    /// The `matrix.to` link of a room or space: its main address, or its ID
    /// with servers to join through, as "Copy Link" copies it.
    pub fn room_link(&self, room_id: String) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .ok_or_else(|| anyhow!("unknown room"))?;
            Ok(room.matrix_to_permalink().await?.to_string())
        })
    }

    /// Whether the user may invite people to `room_id`.
    pub fn can_invite(&self, room_id: String) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .ok_or_else(|| anyhow!("unknown room"))?;
            Ok(room
                .power_levels_or_default()
                .await
                .user_can_invite(room.own_user_id()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str, is_space: bool, open: bool) -> HierarchyRoom {
        HierarchyRoom {
            room_id: id.into(),
            is_space,
            open,
            via: Vec::new(),
        }
    }

    fn ids(rooms: &[&HierarchyRoom]) -> Vec<String> {
        rooms.iter().map(|room| room.room_id.clone()).collect()
    }

    #[test]
    fn joins_open_rooms_the_user_is_outside_of_spaces_first() {
        let rooms = [
            room("!a", false, true),
            room("!joined", false, true),
            room("!invite-only", false, false),
            room("!sub", true, true),
            room("!banned", false, true),
            room("!b", false, true),
        ];
        let standing = |id: &str| match id {
            "!joined" => Standing::Joined,
            "!banned" => Standing::Banned,
            _ => Standing::Outside,
        };
        assert_eq!(ids(&joinable(&rooms, standing)), ["!sub", "!a", "!b"]);
    }

    #[test]
    fn auto_join_only_takes_rooms_it_has_not_seen() {
        let rooms = [room("!old", false, true), room("!new", false, true)];
        let seen = vec!["!old".to_owned(), "!gone".to_owned()];
        assert_eq!(ids(&unseen(&rooms, &seen)), ["!new"]);
        // Turned on just now: everything is new.
        assert_eq!(ids(&unseen(&rooms, &[])), ["!old", "!new"]);
    }

    #[test]
    fn failed_rooms_are_tried_again_next_time() {
        let rooms = [
            room("!a", false, true),
            room("!b", false, true),
            room("!c", false, false),
        ];
        assert_eq!(seen_after(&rooms, &["!b".to_owned()]), ["!a", "!c"]);
    }

    #[test]
    fn via_servers_come_from_the_parent_child_event() {
        let chunks: Vec<SpaceHierarchyRoomsChunk> = serde_json::from_value(serde_json::json!(
            [
                {
                    "room_id": "!space:a.org",
                    "room_type": "m.space",
                    "num_joined_members": 3,
                    "join_rule": "public",
                    "world_readable": false,
                    "guest_can_join": false,
                    "children_state": [{
                        "type": "m.space.child",
                        "state_key": "!room:b.org",
                        "sender": "@admin:a.org",
                        "origin_server_ts": 1,
                        "content": { "via": ["b.org", "a.org"] }
                    }]
                },
                {
                    "room_id": "!room:b.org",
                    "num_joined_members": 1,
                    "join_rule": "invite",
                    "world_readable": false,
                    "guest_can_join": false,
                    "children_state": []
                }
            ]
        ))
        .unwrap();
        let rooms = hierarchy_rooms(&chunks);
        assert_eq!(rooms[0], room("!space:a.org", true, true));
        assert_eq!(rooms[1].via, ["b.org", "a.org"]);
        assert!(!rooms[1].open);
    }
}
