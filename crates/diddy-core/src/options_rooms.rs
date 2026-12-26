//! Options rooms kept in step across devices and spaces, as the previous
//! client's `roomListSync.ts`, `autoJoin.ts` and `autoCreate.ts` do (iOS
//! uses the same events and rules):
//!
//! - `app.diddy.options_rooms` (account data) lists the rooms used as
//!   options rooms without the marker ("message mode") and the options rooms
//!   left on purpose, for every device of the account.
//! - The options room of every joined space is joined by itself, unless it
//!   was left on purpose.
//! - A space you created, with other members and no Diddy room, gets one
//!   once: `app.diddy.auto_options_rooms` claims the space before the room
//!   is made, so a second device does not make another one and a deleted or
//!   left room does not come back.
//!
//! Pure, no Matrix calls; the service runs it.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::profile::{OPTIONS_ROOM_NAME, TOPIC_TAG};

pub const ROOM_LISTS_EVENT: &str = "app.diddy.options_rooms";
pub const AUTO_CREATED_EVENT: &str = "app.diddy.auto_options_rooms";

const MAX_IDS: usize = 200;
const MAX_SPACES: usize = 200;

/// How long a change waits before the upkeep runs, so that the changes that
/// come with it are answered by the same run. The start of the app is one.
pub const SETTLE: Duration = Duration::from_secs(3);

/// When the upkeep runs: one wait for the changes that come close together,
/// and never two runs at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunSchedule {
    waiting: bool,
    running: bool,
    /// A run was due while one was under way.
    again: bool,
}

impl RunSchedule {
    /// Something changed. `true`: wait [`SETTLE`], then call [`Self::due`].
    pub fn changed(&mut self) -> bool {
        !std::mem::replace(&mut self.waiting, true)
    }

    /// That wait is over. `true`: start a run now.
    pub fn due(&mut self) -> bool {
        self.waiting = false;
        self.start()
    }

    /// A run is wanted now. `true`: start it; otherwise it follows the one
    /// under way.
    pub fn start(&mut self) -> bool {
        let busy = std::mem::replace(&mut self.running, true);
        self.again |= busy;
        !busy
    }

    /// The run is over. `true`: start the next one now.
    pub fn finished(&mut self) -> bool {
        self.running = false;
        std::mem::take(&mut self.again) && self.start()
    }
}

/// Rooms are only created a while after the start, at a random moment: when
/// two devices start together, the first one's claim reaches the other one
/// before it looks.
pub const CREATE_AFTER: Duration = Duration::from_secs(60);
pub const CREATE_JITTER: Duration = Duration::from_secs(30);

/// When this start may create rooms; `random` is in `0..1`.
pub fn create_delay(random: f64) -> Duration {
    CREATE_AFTER + CREATE_JITTER.mul_f64(random.clamp(0., 1.))
}

fn is_room_id(id: &str) -> bool {
    id.starts_with('!') && id.len() <= 255
}

/// Room ids without duplicates; the newest (last) 200 are kept.
fn clean_ids(value: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in value.and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = id.as_str().filter(|id| is_room_id(id))
            && !out.iter().any(|known| known == id)
        {
            out.push(id.to_owned());
        }
    }
    let skip = out.len().saturating_sub(MAX_IDS);
    out.split_off(skip)
}

/// `app.diddy.options_rooms`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomLists {
    /// Options rooms without the marker ("message mode").
    pub light: Vec<String>,
    /// Options rooms left on purpose: never joined by themselves again.
    pub left: Vec<String>,
}

impl RoomLists {
    /// `None` when the account has no lists (or they are unreadable).
    pub fn parse(content: &Value) -> Option<Self> {
        let content = content.as_object()?;
        if !content.get("light").is_some_and(Value::is_array)
            && !content.get("left").is_some_and(Value::is_array)
        {
            return None;
        }
        Some(Self {
            light: clean_ids(content.get("light")),
            left: clean_ids(content.get("left")),
        })
    }

    pub fn to_json(&self) -> Value {
        let ids = |ids: &[String]| clean_ids(Some(&Value::from(ids.to_vec())));
        json!({ "v": 1, "light": ids(&self.light), "left": ids(&self.left) })
    }

    /// The lists after the user left `room_id`: it is no options room of
    /// theirs any more and is not joined again by itself. `None` when
    /// nothing changes.
    pub fn after_leaving(&self, room_id: &str) -> Option<Self> {
        if !is_room_id(room_id) {
            return None;
        }
        let mut next = self.clone();
        next.light.retain(|id| id != room_id);
        if !next.left.iter().any(|id| id == room_id) {
            next.left.push(room_id.to_owned());
        }
        (next != *self).then_some(next)
    }

    /// Message-mode rooms that were not left since.
    pub fn light_rooms(&self) -> Vec<String> {
        self.light
            .iter()
            .filter(|id| !self.left.contains(id))
            .cloned()
            .collect()
    }
}

/// One space's claim in `app.diddy.auto_options_rooms`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoCreatedEntry {
    /// Milliseconds since the epoch.
    pub at: i64,
    pub room_id: Option<String>,
}

/// Spaces that got (or are getting) a room from one of the user's devices.
pub type AutoCreated = BTreeMap<String, AutoCreatedEntry>;

pub fn parse_auto_created(content: &Value) -> AutoCreated {
    let mut out = AutoCreated::new();
    let Some(spaces) = content.get("spaces").and_then(Value::as_object) else {
        return out;
    };
    for (space_id, entry) in spaces {
        if !is_room_id(space_id) {
            continue;
        }
        let Some(at) = entry
            .get("at")
            .and_then(Value::as_f64)
            .filter(|at| at.is_finite())
        else {
            continue;
        };
        let room_id = entry
            .get("roomId")
            .and_then(Value::as_str)
            .filter(|id| id.starts_with('!'))
            .map(str::to_owned);
        out.insert(
            space_id.clone(),
            AutoCreatedEntry {
                at: at as i64,
                room_id,
            },
        );
    }
    out
}

/// The account data content with `entry` for `space_id`; past 200 spaces
/// the oldest are dropped.
pub fn auto_created_content(
    current: &AutoCreated,
    space_id: &str,
    entry: AutoCreatedEntry,
) -> Value {
    let mut all = current.clone();
    all.insert(space_id.to_owned(), entry);
    let mut entries: Vec<(String, AutoCreatedEntry)> = all.into_iter().collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.1.at));
    entries.truncate(MAX_SPACES);
    let spaces: Map<String, Value> = entries
        .into_iter()
        .map(|(space_id, entry)| {
            let mut value = json!({ "at": entry.at });
            if let Some(room_id) = entry.room_id {
                value["roomId"] = Value::from(room_id);
            }
            (space_id, value)
        })
        .collect();
    json!({ "v": 1, "spaces": spaces })
}

/// What decides whether a space gets an options room by itself.
#[derive(Clone, Copy, Debug)]
pub struct AutoCreateFacts {
    /// The user sent the space's `m.room.create`.
    pub is_creator: bool,
    /// The user may add rooms to the space (`m.space.child`).
    pub can_add_rooms: bool,
    pub joined_members: u64,
    /// One of the user's devices made (or is making) a room for it.
    pub claimed: bool,
    /// `None` when the space's rooms could not be read completely.
    pub has_diddy_room: Option<bool>,
}

pub fn should_auto_create(facts: AutoCreateFacts) -> bool {
    facts.is_creator
        && facts.can_add_rooms
        && facts.joined_members >= 2
        && !facts.claimed
        && facts.has_diddy_room == Some(false)
}

/// A room below a space, from its hierarchy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceRoom {
    pub room_id: String,
    pub name: Option<String>,
    pub topic: Option<String>,
    /// Servers to join through, from the space's `m.space.child`.
    pub via: Vec<String>,
}

/// Where the user stands in a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    Joined,
    Banned,
    Outside,
}

fn tagged(room: &SpaceRoom) -> bool {
    room.topic.as_deref().is_some_and(|t| t.contains(TOPIC_TAG))
}

/// `joinOptionsRoomOfSpace`: the space's options room to join, named
/// exactly like it or tagged in the topic, unless the user is in it, banned
/// from it or left it on purpose.
pub fn options_room_to_join<'a>(
    rooms: &'a [SpaceRoom],
    space_id: &str,
    membership: impl Fn(&str) -> Membership,
    left: &[String],
) -> Option<&'a SpaceRoom> {
    rooms.iter().find(|room| {
        room.room_id != space_id
            && (room.name.as_deref() == Some(OPTIONS_ROOM_NAME) || tagged(room))
            && membership(&room.room_id) == Membership::Outside
            && !left.contains(&room.room_id)
    })
}

/// Whether a space has a Diddy room among its rooms, joined or not: named
/// like the options room (any case) or tagged in the topic.
pub fn has_diddy_room(rooms: &[SpaceRoom], space_id: &str) -> bool {
    rooms.iter().any(|room| {
        room.room_id != space_id
            && (room
                .name
                .as_deref()
                .is_some_and(|name| name.trim().eq_ignore_ascii_case(OPTIONS_ROOM_NAME))
                || tagged(room))
    })
}

/// Servers to join a room of a space through: the space's `via`, else the
/// room id's server.
pub fn join_via(room: &SpaceRoom) -> Vec<String> {
    if !room.via.is_empty() {
        return room.via.clone();
    }
    room.room_id
        .split_once(':')
        .map(|(_, server)| vec![server.to_owned()])
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_lists_are_cleaned() {
        let lists = RoomLists::parse(&json!({
            "light": ["!a:x", "!a:x", "nope", 5, "!b:x"],
        }))
        .unwrap();
        assert_eq!(lists.light, ["!a:x", "!b:x"]);
        assert!(lists.left.is_empty());
        assert_eq!(RoomLists::parse(&json!({ "v": 1 })), None);
        assert_eq!(RoomLists::parse(&json!([])), None);

        let many: Vec<String> = (0..250).map(|i| format!("!r{i}:x")).collect();
        let lists = RoomLists::parse(&json!({ "left": many })).unwrap();
        assert_eq!(lists.left.len(), 200);
        assert_eq!(lists.left[0], "!r50:x");
        assert_eq!(
            lists.to_json(),
            json!({ "v": 1, "light": [], "left": lists.left })
        );
    }

    #[test]
    fn leaving_moves_a_room_to_the_left_list() {
        let lists = RoomLists {
            light: vec!["!a:x".into(), "!b:x".into()],
            left: vec![],
        };
        let next = lists.after_leaving("!a:x").unwrap();
        assert_eq!(next.light, ["!b:x"]);
        assert_eq!(next.left, ["!a:x"]);
        assert_eq!(next.after_leaving("!a:x"), None);
        assert_eq!(lists.after_leaving("#alias:x"), None);

        let both = RoomLists {
            light: vec!["!a:x".into(), "!b:x".into()],
            left: vec!["!b:x".into()],
        };
        assert_eq!(both.light_rooms(), ["!a:x"]);
    }

    #[test]
    fn auto_created_claims() {
        let claims = parse_auto_created(&json!({
            "v": 1,
            "spaces": {
                "!s1:x": { "at": 10, "roomId": "!r:x" },
                "!s2:x": { "at": 20, "roomId": "bad" },
                "!s3:x": { "at": "soon" },
                "#alias:x": { "at": 5 },
            }
        }));
        assert_eq!(claims.len(), 2);
        assert_eq!(claims["!s1:x"].room_id.as_deref(), Some("!r:x"));
        assert_eq!(claims["!s2:x"].room_id, None);
        assert!(parse_auto_created(&json!("x")).is_empty());

        let content = auto_created_content(
            &claims,
            "!s4:x",
            AutoCreatedEntry {
                at: 30,
                room_id: None,
            },
        );
        assert_eq!(content["spaces"]["!s4:x"], json!({ "at": 30 }));
        assert_eq!(
            content["spaces"]["!s1:x"],
            json!({ "at": 10, "roomId": "!r:x" })
        );

        let crowd: AutoCreated = (0..200)
            .map(|i| {
                (
                    format!("!s{i}:x"),
                    AutoCreatedEntry {
                        at: 100 + i,
                        room_id: None,
                    },
                )
            })
            .collect();
        let content = auto_created_content(
            &crowd,
            "!new:x",
            AutoCreatedEntry {
                at: 1000,
                room_id: None,
            },
        );
        let spaces = content["spaces"].as_object().unwrap();
        assert_eq!(spaces.len(), 200);
        assert!(spaces.contains_key("!new:x"));
        assert!(!spaces.contains_key("!s0:x"));
    }

    #[test]
    fn auto_create_rules() {
        let facts = AutoCreateFacts {
            is_creator: true,
            can_add_rooms: true,
            joined_members: 2,
            claimed: false,
            has_diddy_room: Some(false),
        };
        assert!(should_auto_create(facts));
        assert!(!should_auto_create(AutoCreateFacts {
            is_creator: false,
            ..facts
        }));
        assert!(!should_auto_create(AutoCreateFacts {
            can_add_rooms: false,
            ..facts
        }));
        assert!(!should_auto_create(AutoCreateFacts {
            joined_members: 1,
            ..facts
        }));
        assert!(!should_auto_create(AutoCreateFacts {
            claimed: true,
            ..facts
        }));
        assert!(!should_auto_create(AutoCreateFacts {
            has_diddy_room: None,
            ..facts
        }));
        assert!(!should_auto_create(AutoCreateFacts {
            has_diddy_room: Some(true),
            ..facts
        }));
    }

    fn room(id: &str, name: Option<&str>, topic: Option<&str>) -> SpaceRoom {
        SpaceRoom {
            room_id: id.into(),
            name: name.map(str::to_owned),
            topic: topic.map(str::to_owned),
            via: vec![],
        }
    }

    #[test]
    fn finds_the_options_room_of_a_space() {
        let rooms = [
            room("!space:x", Some(OPTIONS_ROOM_NAME), None),
            room("!general:x", Some("General"), None),
            room("!joined:x", Some(OPTIONS_ROOM_NAME), None),
            room("!left:x", None, Some(&format!("Profiles {TOPIC_TAG}"))),
            room("!lower:x", Some(&OPTIONS_ROOM_NAME.to_lowercase()), None),
            room("!tagged:x", Some("Anything"), Some(TOPIC_TAG)),
        ];
        let membership = |id: &str| match id {
            "!joined:x" => Membership::Joined,
            _ => Membership::Outside,
        };
        let left = vec!["!left:x".to_owned()];
        let found = options_room_to_join(&rooms, "!space:x", membership, &left).unwrap();
        // Joining wants the exact name; the lower-case one only counts as
        // existing.
        assert_eq!(found.room_id, "!tagged:x");
        assert!(has_diddy_room(&rooms[4..5], "!space:x"));
        assert!(!has_diddy_room(&rooms[..2], "!space:x"));
        let banned = |_: &str| Membership::Banned;
        assert_eq!(options_room_to_join(&rooms, "!space:x", banned, &[]), None);
    }

    #[test]
    fn joins_through_the_space_or_the_rooms_server() {
        let mut options = room("!o:example.org", None, None);
        assert_eq!(join_via(&options), ["example.org"]);
        options.via = vec!["matrix.org".into()];
        assert_eq!(join_via(&options), ["matrix.org"]);
    }

    #[test]
    fn changes_that_come_together_make_one_run() {
        let mut schedule = RunSchedule::default();
        assert!(schedule.changed());
        assert!(!schedule.changed());
        assert!(schedule.due());
        assert!(!schedule.finished());

        // One that arrives during a run is answered after it.
        assert!(schedule.start());
        assert!(schedule.changed());
        assert!(!schedule.due());
        assert!(!schedule.start());
        assert!(schedule.finished());
        assert!(!schedule.finished());
    }

    #[test]
    fn creating_waits_a_random_while() {
        assert_eq!(create_delay(0.), Duration::from_secs(60));
        assert_eq!(create_delay(1.), Duration::from_secs(90));
        assert_eq!(create_delay(7.), Duration::from_secs(90));
    }
}
