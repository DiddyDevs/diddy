//! "Join All Rooms" and "Auto-Join Rooms" of a space's menu, as the previous
//! client has them (`utils/spaceJoin.ts`): the whole tree of a space from the
//! server's `/hierarchy`, the rooms in it the user may join on their own, and
//! joining them.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use matrix_sdk::ruma::api::client::space::{SpaceHierarchyRoomsChunk, get_hierarchy};
use matrix_sdk::ruma::room::{JoinRuleSummary, RoomType};
use matrix_sdk::ruma::{OwnedRoomId, OwnedRoomOrAliasId, OwnedServerName, RoomId, UInt};
use matrix_sdk::{Client, RoomState};
use tracing::{debug, warn};

use crate::room_state::is_replaced;
use crate::service::{Core, CoreFuture};

mod look;

use look::{Child, Look};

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
            anyhow!(diddy_i18n::t!("Could not load the rooms of this space."))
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

/// Whether only the server can tell of rooms added below the space from now
/// on, or a room is still to be joined (see [`look::UNSURE_MS`]).
fn unsure(rooms: &[HierarchyRoom], failed: &[String], standing: impl Fn(&str) -> Standing) -> bool {
    !failed.is_empty()
        || rooms
            .iter()
            .any(|room| room.is_space && standing(&room.room_id) != Standing::Joined)
}

use crate::retention::now_ms;

/// The rooms below `space_id` in the store: the children of the space and of
/// every sub-space the user is in. `None` when they could not be read.
async fn stored_children(client: &Client, space_id: &RoomId) -> Option<Vec<Child>> {
    let mut children = Vec::new();
    let mut visited = HashSet::new();
    let mut spaces = vec![space_id.to_owned()];
    while let Some(space_id) = spaces.pop() {
        let Some(space) = client.get_room(&space_id) else {
            continue;
        };
        if !visited.insert(space_id) || space.state() != RoomState::Joined || !space.is_space() {
            continue;
        }
        for child in crate::room_state::read_space_children(&space).await? {
            spaces.extend(RoomId::parse(&child.id));
            children.push(Child {
                id: child.id,
                sent: child.sent,
            });
        }
    }
    children.retain(|child| child.id != space_id.as_str());
    Some(children)
}

fn look_key(space_id: &RoomId) -> String {
    format!("app.diddy.auto_join.{space_id}")
}

async fn read_look(client: &Client, space_id: &RoomId) -> Option<Look> {
    let stored = client
        .state_store()
        .get_custom_value(look_key(space_id).as_bytes())
        .await;
    serde_json::from_slice(&stored.ok()??).ok()
}

async fn write_look(client: &Client, space_id: &RoomId, look: &Look) {
    let Ok(bytes) = serde_json::to_vec(look) else {
        return;
    };
    if let Err(err) = client
        .state_store()
        .set_custom_value_no_read(look_key(space_id).as_bytes(), bytes)
        .await
    {
        debug!("remembering the rooms of {space_id} failed: {err:#}");
    }
}

/// Tells a run of auto-join to stop, from the outside. Clones share the
/// state; once stopped it stays so.
#[derive(Clone, Debug, Default)]
pub struct StopSignal(Arc<AtomicBool>);

impl StopSignal {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Joins `rooms` one by one with `attempt`, which says whether it worked. A
/// room can become joinable once the sub-space it is restricted to was
/// joined, so failures get a second try. After `stop` no further room is
/// tried; those left out are in neither list of the outcome.
async fn join_each<'a, F: Future<Output = bool>>(
    rooms: &[&'a HierarchyRoom],
    stop: &StopSignal,
    attempt: impl Fn(&'a HierarchyRoom) -> F,
) -> JoinOutcome {
    let mut outcome = JoinOutcome::default();
    let mut retry = Vec::new();
    for &room in rooms {
        if stop.is_stopped() {
            return outcome;
        }
        if attempt(room).await {
            outcome.joined.push(room.room_id.clone());
        } else {
            retry.push(room);
        }
    }
    for room in retry {
        if stop.is_stopped() {
            return outcome;
        }
        if attempt(room).await {
            outcome.joined.push(room.room_id.clone());
        } else {
            outcome.failed.push(room.room_id.clone());
        }
    }
    outcome
}

async fn join_room(client: &Client, room: &HierarchyRoom) -> bool {
    let Ok(target) = OwnedRoomOrAliasId::try_from(room.room_id.as_str()) else {
        return false;
    };
    let via: Vec<OwnedServerName> = room
        .via
        .iter()
        .filter_map(|server| OwnedServerName::try_from(server.as_str()).ok())
        .collect();
    match crate::other_servers::join(client, &target, &via).await {
        Ok(_) => true,
        Err(err) => {
            warn!("joining {} failed: {err:#}", room.room_id);
            false
        }
    }
}

async fn join_rooms(client: &Client, rooms: &[&HierarchyRoom], stop: &StopSignal) -> JoinOutcome {
    join_each(rooms, stop, |room| join_room(client, room)).await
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
            // Asked for once, not a switch: it runs to its end.
            let outcome = join_rooms(&client, &joinable, &StopSignal::default()).await;
            core.emit_room_state(&client).await;
            Ok(JoinAll::Joined(outcome))
        })
    }

    /// One run of auto-join for `space_id`: joins the rooms below it that are
    /// not in `seen` (see [`unseen`]) and returns what to remember as seen
    /// next time. `None` if there is nothing to look for since the last run
    /// (see [`Look`]), or the user is not in the space (any more).
    pub fn auto_join_space(
        &self,
        space_id: String,
        seen: Vec<String>,
        stop: StopSignal,
    ) -> CoreFuture<Option<Vec<String>>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            if standing(&client, &space_id) != Standing::Joined {
                return Ok(None);
            }
            let space_id = RoomId::parse(&space_id)?;
            // Before the request: a room added while it runs is not covered.
            let children = stored_children(&client, &space_id).await;
            if let Some(children) = &children
                && let Some(look) = read_look(&client, &space_id).await
                && look.holds(children, &seen, now_ms())
            {
                return Ok(None);
            }
            let rooms = space_rooms(&client, &space_id).await?;
            let fresh: Vec<HierarchyRoom> = unseen(&rooms, &seen).into_iter().cloned().collect();
            let joinable = joinable(&fresh, |id| standing(&client, id));
            let outcome = join_rooms(&client, &joinable, &stop).await;
            if !outcome.joined.is_empty() {
                core.emit_room_state(&client).await;
            }
            if stop.is_stopped() {
                return Ok(None);
            }
            let seen = seen_after(&rooms, &outcome.failed);
            let unsure = unsure(&rooms, &outcome.failed, |id| standing(&client, id));
            let children = children.unwrap_or_default();
            let look = Look::new(&rooms, &children, unsure, &seen, now_ms());
            write_look(&client, &space_id, &look).await;
            Ok(Some(seen))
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
            Ok(room
                .matrix_to_permalink()
                .await
                .map_err(crate::tasks::error)?
                .to_string())
        })
    }

    /// The rooms and spaces the user may invite people to, without those
    /// that were replaced. Reads the local store only.
    pub fn rooms_open_to_invites(&self) -> CoreFuture<HashSet<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let joined = client.joined_rooms();
            let joined_ids: HashSet<OwnedRoomId> = joined
                .iter()
                .map(|room| room.room_id().to_owned())
                .collect();
            let mut open = HashSet::new();
            for room in &joined {
                let levels = room.power_levels_or_default().await;
                if levels.user_can_invite(room.own_user_id())
                    && !is_replaced(&client, room, &joined_ids)
                {
                    open.insert(room.room_id().to_string());
                }
            }
            Ok(open)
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
    use std::cell::{Cell, RefCell};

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
    fn only_the_server_tells_of_rooms_in_a_space_the_user_is_not_in() {
        let rooms = [room("!sub", true, false), room("!a", false, false)];
        let standing = |joined: bool| {
            move |id: &str| match id {
                "!sub" if joined => Standing::Joined,
                _ => Standing::Outside,
            }
        };
        assert!(!unsure(&rooms, &[], standing(true)));
        assert!(unsure(&rooms, &[], standing(false)));
        assert!(unsure(&rooms, &["!a".to_owned()], standing(true)));
    }

    #[tokio::test]
    async fn a_room_that_fails_gets_a_second_try() {
        let (a, b) = (room("!a", false, true), room("!b", false, true));
        let tried = RefCell::new(Vec::new());
        let outcome = join_each(&[&a, &b], &StopSignal::default(), |room| {
            tried.borrow_mut().push(room.room_id.clone());
            std::future::ready(room.room_id == "!b")
        })
        .await;
        assert_eq!(tried.into_inner(), ["!a", "!b", "!a"]);
        assert_eq!(outcome.joined, ["!b"]);
        assert_eq!(outcome.failed, ["!a"]);
    }

    #[tokio::test]
    async fn no_further_room_is_joined_once_stopped() {
        let rooms = ["!a", "!b", "!c"].map(|id| room(id, false, true));
        let rooms: Vec<&HierarchyRoom> = rooms.iter().collect();
        let stop = StopSignal::default();
        // Stopped while the second join is on its way: that one still counts.
        let outcome = join_each(&rooms, &stop, |room| {
            if room.room_id == "!b" {
                stop.stop();
            }
            std::future::ready(true)
        })
        .await;
        assert_eq!(outcome.joined, ["!a", "!b"]);
        assert!(outcome.failed.is_empty());
    }

    #[tokio::test]
    async fn no_second_try_once_stopped() {
        let a = room("!a", false, true);
        let stop = StopSignal::default();
        let tries = Cell::new(0);
        join_each(&[&a], &stop, |_| {
            tries.set(tries.get() + 1);
            stop.stop();
            std::future::ready(false)
        })
        .await;
        assert_eq!(tries.get(), 1);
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
