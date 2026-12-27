//! "Join All Rooms" and "Auto-Join Rooms" of a space's menu, as the previous
//! client has them (`utils/spaceJoin.ts`): the whole tree of a space from the
//! server's `/hierarchy`, the rooms in it the user may join on their own, and
//! joining them.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use matrix_sdk::ruma::api::client::space::{SpaceHierarchyRoomsChunk, get_hierarchy};
use matrix_sdk::ruma::room::{JoinRuleSummary, RoomType};
use matrix_sdk::ruma::{OwnedRoomOrAliasId, OwnedServerName, RoomId, UInt};
use matrix_sdk::{Client, RoomState};
use tracing::{debug, warn};
use web_time::{Duration, SystemTime, UNIX_EPOCH};

use crate::membership::rate_limit;
use crate::service::{Core, CoreFuture};

mod look;
mod queue;

use look::{Child, Look};
use queue::{Queue, Tried, Turn};

/// Pages of `/hierarchy` read at most, and rooms per page, as the previous
/// client reads them.
const MAX_PAGES: usize = 40;
const PAGE_SIZE: u32 = 50;
/// How long to leave a server alone that asks for it and does not say for how
/// long.
const PAUSE: Duration = Duration::from_secs(1);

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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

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

/// Joins `rooms` in the order and as many at once as [`Queue`] says. `attempt`
/// gets a room and whether it is the only one meanwhile. A room can become
/// joinable once the sub-space it is restricted to was joined, so failures get
/// a second try. After `stop` no further room is tried; those left out are in
/// neither list of the outcome.
async fn join_each<'a, F: Future<Output = Tried>>(
    rooms: &[&'a HierarchyRoom],
    stop: &StopSignal,
    attempt: impl Fn(&'a HierarchyRoom, bool) -> F,
) -> JoinOutcome {
    let mut queue = Queue::new(rooms.iter().map(|room| room.is_space));
    let mut under_way = FuturesUnordered::new();
    // What the server asked for since the last room was tried.
    let mut pause = Duration::ZERO;
    loop {
        if under_way.is_empty() && !pause.is_zero() && !queue.is_over() && !stop.is_stopped() {
            crate::tasks::time::sleep(std::mem::take(&mut pause)).await;
        }
        while !stop.is_stopped()
            && let Some(Turn { index, alone }) = queue.start_next()
        {
            let tried = attempt(rooms[index], alone);
            under_way.push(async move { (index, tried.await) });
        }
        let Some((index, tried)) = under_way.next().await else {
            break;
        };
        if let Tried::Limited(wait) = tried {
            pause = pause.max(wait);
        }
        queue.ended(index, tried);
    }
    let mut outcome = JoinOutcome::default();
    for (index, room) in rooms.iter().enumerate() {
        match queue.result(index) {
            Some(true) => outcome.joined.push(room.room_id.clone()),
            Some(false) => outcome.failed.push(room.room_id.clone()),
            None => {}
        }
    }
    outcome
}

async fn join_room(client: &Client, room: &HierarchyRoom, alone: bool) -> Tried {
    let Ok(target) = OwnedRoomOrAliasId::try_from(room.room_id.as_str()) else {
        return Tried::Failed;
    };
    let via: Vec<OwnedServerName> = room
        .via
        .iter()
        .filter_map(|server| OwnedServerName::try_from(server.as_str()).ok())
        .collect();
    let joined = if alone {
        crate::other_servers::join(client, &target, &via).await
    } else {
        crate::other_servers::join_once(client, &target, &via).await
    };
    match joined {
        Ok(_) => Tried::Joined,
        Err(err) => {
            warn!("joining {} failed: {err:#}", room.room_id);
            match rate_limit(err.client_api_error_kind()) {
                Some(wait) => Tried::Limited(wait.unwrap_or(PAUSE)),
                None => Tried::Failed,
            }
        }
    }
}

async fn join_rooms(client: &Client, rooms: &[&HierarchyRoom], stop: &StopSignal) -> JoinOutcome {
    join_each(rooms, stop, |room, alone| join_room(client, room, alone)).await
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
    use crate::tasks::time::{Instant, sleep};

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

    fn worked(it_did: bool) -> Tried {
        if it_did { Tried::Joined } else { Tried::Failed }
    }

    #[tokio::test]
    async fn a_room_that_fails_gets_a_second_try() {
        let (a, b) = (room("!a", false, true), room("!b", false, true));
        let tried = RefCell::new(Vec::new());
        let outcome = join_each(&[&a, &b], &StopSignal::default(), |room, _| {
            tried.borrow_mut().push(room.room_id.clone());
            std::future::ready(worked(room.room_id == "!b"))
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
        let outcome = join_each(&rooms, &stop, |room, _| {
            if room.room_id == "!b" {
                stop.stop();
            }
            std::future::ready(worked(true))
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
        join_each(&[&a], &stop, |_, _| {
            tries.set(tries.get() + 1);
            stop.stop();
            std::future::ready(worked(false))
        })
        .await;
        assert_eq!(tries.get(), 1);
    }

    /// Joins `rooms`, which takes a second each, and says when each was tried
    /// and whether it was the only one. The server has too many requests from
    /// `limited` if others come with it, and wants five seconds of peace.
    async fn tries(rooms: &[HierarchyRoom], limited: &str) -> Vec<(String, u64, bool)> {
        let rooms: Vec<&HierarchyRoom> = rooms.iter().collect();
        let start = Instant::now();
        let tries = RefCell::new(Vec::new());
        let outcome = join_each(&rooms, &StopSignal::default(), |room, alone| {
            let at = start.elapsed().as_secs();
            tries.borrow_mut().push((room.room_id.clone(), at, alone));
            let limited = !alone && room.room_id == limited;
            async move {
                if limited {
                    return Tried::Limited(Duration::from_secs(5));
                }
                sleep(Duration::from_secs(1)).await;
                Tried::Joined
            }
        })
        .await;
        assert_eq!(outcome.joined, ids(&rooms));
        assert!(outcome.failed.is_empty());
        tries.into_inner()
    }

    #[tokio::test(start_paused = true)]
    async fn rooms_are_joined_three_at_once_after_the_sub_spaces() {
        let mut rooms = ["!s", "!t", "!a", "!b", "!c", "!d"].map(|id| room(id, false, true));
        rooms[0].is_space = true;
        rooms[1].is_space = true;
        let expected = [
            ("!s", 0, true),
            ("!t", 1, true),
            ("!a", 2, false),
            ("!b", 2, false),
            ("!c", 2, false),
            ("!d", 3, false),
        ];
        let expected = expected.map(|(id, at, alone)| (id.to_owned(), at, alone));
        assert_eq!(tries(&rooms, "").await, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rate_limit_is_waited_out_and_then_it_goes_one_at_a_time() {
        let rooms = ["!a", "!b", "!c", "!d"].map(|id| room(id, false, true));
        let expected = [
            ("!a", 0, false),
            ("!b", 0, false),
            ("!c", 0, false),
            // The two others took a second, then the server had its five.
            ("!b", 6, true),
            ("!d", 7, true),
        ];
        let expected = expected.map(|(id, at, alone)| (id.to_owned(), at, alone));
        assert_eq!(tries(&rooms, "!b").await, expected);
    }

    /// With the SDK's own patience every room would wait for itself, and ask
    /// again at the same moment as the others.
    #[tokio::test]
    async fn a_rate_limit_is_told_at_once_and_from_a_refusal() {
        use matrix_sdk::config::RequestConfig;
        use matrix_sdk::test_utils::mocks::MatrixMockServer;
        use matrix_sdk::test_utils::wiremock::matchers::path_regex;
        use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};
        use serde_json::json;

        let server = MatrixMockServer::new().await;
        let client = server
            .client_builder()
            .on_builder(|builder| builder.request_config(RequestConfig::default()))
            .build()
            .await;
        let limit = json!({
            "errcode": "M_LIMIT_EXCEEDED", "error": "Too many requests", "retry_after_ms": 2000,
        });
        let refusal = json!({ "errcode": "M_FORBIDDEN", "error": "Not invited" });
        for (path, status, body) in [
            ("/join/.*busy", 429_u16, limit),
            ("/join/.*closed", 403, refusal),
        ] {
            Mock::given(path_regex(path))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(1)
                .mount(server.server())
                .await;
        }
        assert_eq!(
            join_room(&client, &room("!busy:x.org", false, true), false).await,
            Tried::Limited(Duration::from_secs(2))
        );
        assert_eq!(
            join_room(&client, &room("!closed:x.org", false, true), false).await,
            Tried::Failed
        );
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
