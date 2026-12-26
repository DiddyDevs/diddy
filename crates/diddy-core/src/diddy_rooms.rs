use std::collections::{HashMap, HashSet};

use matrix_sdk::ruma::api::client::membership::joined_rooms;
use matrix_sdk::ruma::api::client::space::{SpaceHierarchyRoomsChunk, get_hierarchy};
use matrix_sdk::ruma::{RoomId, UInt};
use matrix_sdk::{Client, Room, RoomState};
use tracing::warn;

use crate::profile::{OPTIONS_ROOM_NAME, is_options_room};
use crate::room_address::RoomAddress;
use crate::service::{Core, CoreFuture};

const MAX_PAGES: usize = 3;
const PAGE_SIZE: u32 = 50;

pub const SCAN_INTERVAL_SECS: u64 = 10 * 60;

/// A Diddy room the user can see.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiddyRoom {
    pub room_id: String,
    pub name: String,
    /// The joined space it was found in; empty for a joined room that was
    /// found outside the spaces.
    pub space_id: String,
    pub space_name: String,
    pub joined: bool,
    /// Servers to join through, from the space's `m.space.child` event.
    pub via: Vec<String>,
}

impl DiddyRoom {
    /// What [`Core::join_room_at`] takes; without servers from the space,
    /// the server of the room ID.
    pub fn address(&self) -> RoomAddress {
        let via = if self.via.is_empty() {
            self.room_id
                .split_once(':')
                .map(|(_, server)| server.to_owned())
                .filter(|server| !server.is_empty())
                .into_iter()
                .collect()
        } else {
            self.via.clone()
        };
        RoomAddress {
            target: self.room_id.clone(),
            via,
        }
    }
}

/// A room as one page of `/hierarchy` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    pub room_id: String,
    pub name: Option<String>,
    pub topic: Option<String>,
}

/// The Diddy rooms among the rooms listed below one space, the space itself
/// left out. `via` maps room IDs to the servers of their `m.space.child`
/// events. Membership is checked after the whole scan.
fn diddy_rooms_in(
    space_id: &str,
    space_name: &str,
    listed: &[Listed],
    via: &HashMap<String, Vec<String>>,
) -> Vec<DiddyRoom> {
    listed
        .iter()
        .filter(|room| room.room_id != space_id)
        .filter(|room| is_options_room(room.name.as_deref(), room.topic.as_deref()))
        .map(|room| DiddyRoom {
            room_id: room.room_id.clone(),
            name: room
                .name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| OPTIONS_ROOM_NAME.to_owned()),
            space_id: space_id.to_owned(),
            space_name: space_name.to_owned(),
            joined: false,
            via: via.get(&room.room_id).cloned().unwrap_or_default(),
        })
        .collect()
}

fn as_listed(room: &Room) -> Listed {
    Listed {
        room_id: room.room_id().to_string(),
        name: room.name(),
        topic: room.topic(),
    }
}

/// Adds `more` to `found`, each room once: the first space that lists a
/// room keeps it.
pub(crate) fn merge(found: &mut Vec<DiddyRoom>, more: Vec<DiddyRoom>) {
    for room in more {
        if !found.iter().any(|known| known.room_id == room.room_id) {
            found.push(room);
        }
    }
}

/// Sliding sync may not have reached a hidden room yet. Only offer to join
/// when the server also says we are outside. If the check failed, leave
/// unknown rooms for the next scan.
fn confirm_membership(found: &mut Vec<DiddyRoom>, server: Option<&HashSet<String>>) {
    found.retain_mut(|room| {
        if room.joined {
            return true;
        }
        let Some(ids) = server else { return false };
        room.joined = ids.contains(&room.room_id);
        true
    });
}

fn listed(chunks: &[SpaceHierarchyRoomsChunk]) -> (Vec<Listed>, HashMap<String, Vec<String>>) {
    let mut via = HashMap::new();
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
    let rooms = chunks
        .iter()
        .map(|room| Listed {
            room_id: room.summary.room_id.to_string(),
            name: room.summary.name.clone(),
            topic: room.summary.topic.clone(),
        })
        .collect();
    (rooms, via)
}

/// The pages of `/hierarchy`, and whether none of them failed.
async fn space_chunks(client: &Client, space_id: &RoomId) -> (Vec<SpaceHierarchyRoomsChunk>, bool) {
    let mut chunks = Vec::new();
    let mut from = None;
    let mut ok = true;
    for _ in 0..MAX_PAGES {
        let mut request = get_hierarchy::v1::Request::new(space_id.to_owned());
        request.limit = Some(UInt::from(PAGE_SIZE));
        request.from = from.take();
        match client.send(request).await {
            Ok(response) => {
                chunks.extend(response.rooms);
                from = response.next_batch;
            }
            Err(err) => {
                warn!("looking for Diddy rooms in {space_id} failed: {err:#}");
                ok = false;
                break;
            }
        }
        if from.is_none() {
            break;
        }
    }
    (chunks, ok)
}

/// The rooms below `space` the server has to tell of. Those the user is in
/// are in the store.
async fn listed_below(core: &Core, client: &Client, space: &Room, name: &str) -> Vec<DiddyRoom> {
    let space_id = space.room_id();
    let mut surveyed = core.space_survey().lock().await;
    let joined = |_: &str, state: Option<RoomState>| state == Some(RoomState::Joined);
    let wanted = |id: &str| !is_joined(client, id);
    let Some(asked) = surveyed.question(client, space, joined, wanted).await else {
        return Vec::new();
    };
    let (chunks, ok) = space_chunks(client, space_id).await;
    let (rooms, via) = listed(&chunks);
    if ok {
        let answer = rooms.iter().map(|room| {
            (
                room.room_id.as_str(),
                room.name.as_deref(),
                room.topic.as_deref(),
            )
        });
        surveyed.answered(client, space_id, &asked, answer).await;
    }
    diddy_rooms_in(space_id.as_str(), name, &rooms, &via)
}

fn is_joined(client: &Client, room_id: &str) -> bool {
    RoomId::parse(room_id)
        .ok()
        .and_then(|id| client.get_room(&id))
        .is_some_and(|room| room.state() == RoomState::Joined)
}

impl Core {
    /// The Diddy rooms in the joined spaces, and the joined rooms that are
    /// Diddy rooms outside them.
    pub fn find_diddy_rooms(&self) -> CoreFuture<Vec<DiddyRoom>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut found = Vec::new();
            let spaces: Vec<Room> = client
                .joined_rooms()
                .into_iter()
                .filter(|room| room.is_space())
                .collect();
            for space in &spaces {
                let name = space.name().unwrap_or_default();
                merge(&mut found, listed_below(&core, &client, space, &name).await);
                let children: Vec<Listed> = crate::room_state::space_children(space)
                    .await
                    .iter()
                    .filter_map(|child| RoomId::parse(&child.id).ok())
                    .filter_map(|id| client.get_room(&id))
                    .filter(|room| room.state() == RoomState::Joined)
                    .map(|room| as_listed(&room))
                    .collect();
                merge(
                    &mut found,
                    diddy_rooms_in(space.room_id().as_str(), &name, &children, &HashMap::new()),
                );
            }
            core.space_survey()
                .lock()
                .await
                .save(&client, &spaces)
                .await;
            let outside: Vec<Listed> = client
                .joined_rooms()
                .iter()
                .filter(|room| !room.is_space())
                .map(as_listed)
                .collect();
            merge(
                &mut found,
                diddy_rooms_in("", "", &outside, &HashMap::new()),
            );
            // A join may have completed while we were paging through the
            // other spaces. Recheck before making one account-wide request.
            for room in &mut found {
                room.joined = is_joined(&client, &room.room_id);
            }
            if found.iter().any(|room| !room.joined) {
                let ids = match client.send(joined_rooms::v3::Request::new()).await {
                    Ok(response) => Some(
                        response
                            .joined_rooms
                            .iter()
                            .map(ToString::to_string)
                            .collect(),
                    ),
                    Err(err) => {
                        warn!("checking Diddy room membership failed: {err:#}");
                        None
                    }
                };
                confirm_membership(&mut found, ids.as_ref());
            }
            Ok(found)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(room_id: &str, name: Option<&str>, topic: Option<&str>) -> Listed {
        Listed {
            room_id: room_id.into(),
            name: name.map(Into::into),
            topic: topic.map(Into::into),
        }
    }

    fn found(room_id: &str, space_id: &str, joined: bool) -> DiddyRoom {
        DiddyRoom {
            room_id: room_id.into(),
            name: OPTIONS_ROOM_NAME.into(),
            space_id: space_id.into(),
            space_name: String::new(),
            joined,
            via: Vec::new(),
        }
    }

    #[test]
    fn diddy_rooms_are_found_by_name_or_topic_tag() {
        let tag = crate::profile::TOPIC_TAG;
        let rooms = [
            listed("!space:x.org", Some("Diddy Options"), None),
            listed("!a:x.org", Some("diddy options"), None),
            listed("!b:x.org", None, Some(&format!("Profiles {tag}"))),
            listed("!c:x.org", Some("General"), Some("Chat")),
        ];
        let via = HashMap::from([("!a:x.org".to_owned(), vec!["y.org".to_owned()])]);
        let rooms = diddy_rooms_in("!space:x.org", "Friends", &rooms, &via);
        let ids: Vec<_> = rooms.iter().map(|room| room.room_id.as_str()).collect();
        // The space itself is never one of its rooms.
        assert_eq!(ids, ["!a:x.org", "!b:x.org"]);
        assert_eq!(rooms[0].via, ["y.org"]);
        assert_eq!(rooms[0].space_name, "Friends");
        // A room without a name is called like the options room.
        assert_eq!(rooms[1].name, OPTIONS_ROOM_NAME);
    }

    #[test]
    fn a_partial_sync_does_not_list_an_already_joined_room_as_missing() {
        let mut rooms = vec![
            found("!synced:x", "!one:x", true),
            found("!pending:x", "!two:x", false),
            found("!outside:x", "!three:x", false),
        ];
        let mut offline = rooms.clone();
        confirm_membership(&mut offline, None);
        assert_eq!(offline, rooms[..1]);

        let server = HashSet::from(["!pending:x".to_owned()]);
        confirm_membership(&mut rooms, Some(&server));
        assert!(rooms[0].joined && rooms[1].joined);
        assert!(!rooms[2].joined);
    }

    #[test]
    fn each_room_is_listed_once() {
        let mut all = vec![found("!a:x.org", "!s1:x.org", false)];
        merge(
            &mut all,
            vec![
                found("!a:x.org", "!s2:x.org", false),
                found("!b:x.org", "!s2:x.org", false),
            ],
        );
        let spaces: Vec<_> = all.iter().map(|room| room.space_id.as_str()).collect();
        assert_eq!(spaces, ["!s1:x.org", "!s2:x.org"]);
    }

    #[test]
    fn rooms_are_joined_through_the_space_or_their_own_server() {
        let mut room = found("!a:x.org", "!s:x.org", false);
        assert_eq!(room.address().via, ["x.org"]);
        assert_eq!(room.address().target, "!a:x.org");
        room.via = vec!["y.org".into(), "z.org".into()];
        assert_eq!(room.address().via, ["y.org", "z.org"]);
    }
}
