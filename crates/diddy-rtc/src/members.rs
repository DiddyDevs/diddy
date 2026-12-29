//! Who is in the room's call, in both formats of memberships, and the events that put us there.
//!
//! PROTOCOL.md 1 and 2. Everything read here was written by others: a field of the wrong type or
//! size makes a membership not count, nothing more.

use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};

use crate::names;
use crate::port::{CallRoom, DeviceAddress, Origin, Outgoing, Place, RoomEvent, Transport};
use crate::view::Intent;

/// The longest id that is taken: user and device ids, member ids.
const LONGEST_ID: usize = 255;
const LONGEST_URL: usize = 2048;
/// No member publishes on more media servers than this.
const MOST_TRANSPORTS: usize = 8;
/// How long a membership in room state lasts that does not say (PROTOCOL 2.2).
const STATE_EXPIRES_MS: u64 = 4 * 60 * 60 * 1000;

/// How a membership is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    /// The current one: a sticky event.
    Sticky,
    /// The one before 2026: a state event.
    State,
}

/// A device that is in the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// Its member id, which keys and tokens name it by.
    pub id: String,
    pub user_id: String,
    /// `None` if it cannot be told, or if the event claims another device than the one that
    /// encrypted it. Such a member gets no key.
    pub device_id: Option<String>,
    pub format: Format,
    /// Of the current membership event.
    pub event_id: String,
    pub slot_id: String,
    pub joined_at_ms: u64,
    /// `None` for a sticky membership, which is gone when its event is.
    pub expires_at_ms: Option<u64>,
    /// Where it publishes, the preferred one first.
    pub transports: Vec<Transport>,
    pub intent: Option<Intent>,
    /// The to-device type their client reads keys from (PROTOCOL 3.1).
    pub key_type: &'static str,
}

impl Member {
    /// Where keys for this member go.
    pub fn address(&self) -> Option<DeviceAddress> {
        Some(DeviceAddress {
            user_id: self.user_id.clone(),
            device_id: self.device_id.clone()?,
        })
    }
}

/// Who is in the call at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Present {
    /// By the time they joined, then by user, device and member id.
    pub members: Vec<Member>,
    /// When the next of them expires, so that the list has to be made again.
    pub changes_at_ms: Option<u64>,
}

/// The members of the room's call, of both formats (PROTOCOL 1.6 and 2).
///
/// A slot that was never opened hides nobody, as in matrix-js-sdk; a closed one hides the sticky
/// memberships (1.1).
pub fn present(room: &CallRoom, now_ms: u64) -> Present {
    let slots = Slots::of(room);
    let mut members = sticky_members(room, &slots);
    members.extend(
        state_members(room).filter(|member| member.expires_at_ms.is_none_or(|ends| now_ms < ends)),
    );
    // A device that appears twice under one member id is one member: the newer event counts.
    let mut newest: BTreeMap<(Format, String, String), Member> = BTreeMap::new();
    for member in members {
        let key = (member.format, member.user_id.clone(), member.id.clone());
        let older = newest.get(&key).is_none_or(|known| {
            (known.joined_at_ms, &known.event_id) < (member.joined_at_ms, &member.event_id)
        });
        if older {
            newest.insert(key, member);
        }
    }
    let mut members: Vec<Member> = newest.into_values().collect();
    order(&mut members);
    let changes_at_ms = members.iter().filter_map(|m| m.expires_at_ms).min();
    Present {
        members,
        changes_at_ms,
    }
}

/// Stable display order, also for members held through a temporary absence.
pub(crate) fn order(members: &mut [Member]) {
    members.sort_by(|a, b| {
        (a.joined_at_ms, &a.user_id, &a.device_id, &a.id).cmp(&(
            b.joined_at_ms,
            &b.user_id,
            &b.device_id,
            &b.id,
        ))
    });
}

/// Whether the room's call may be held (PROTOCOL 1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// There is no slot event.
    Missing,
    /// Closed, or not a valid open slot.
    Closed,
    Open,
}

/// The slot id to join with and the state of the room call's slot (PROTOCOL 1.2).
///
/// Both spellings are one slot: it is open if either is. The one that sticky members use wins,
/// since matrix-js-sdk only sees members of its own spelling.
pub fn slot(room: &CallRoom) -> (String, Slot) {
    let slots = Slots::of(room);
    let members = sticky_members(room, &slots);
    let used = |id: &str| members.iter().any(|member| member.slot_id == id);
    let open = |id: &str| slots.of_id(id) == Slot::Open;
    let both = [names::ROOM_SLOT, names::ROOM_SLOT_MSC];
    let id = both
        .into_iter()
        .find(|id| used(id))
        .or_else(|| both.into_iter().find(|id| open(id)))
        .unwrap_or(names::ROOM_SLOT);
    let state = if slots.any_open() {
        Slot::Open
    } else {
        slots.of_id(id)
    };
    (id.to_owned(), state)
}

/// The event that opens a slot.
pub fn slot_event(slot_id: &str, encrypted: bool) -> Outgoing {
    let mut content = json!({
        "status": "open",
        "application": { "type": names::APPLICATION },
    });
    if encrypted {
        content["encryption"] = json!({ "type": names::PER_MEMBER.send });
    }
    Outgoing {
        event_type: names::SLOT.send.to_owned(),
        place: Place::State {
            state_key: slot_id.to_owned(),
        },
        content,
    }
}

/// Our own membership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    pub user_id: String,
    pub device_id: String,
    pub member_id: String,
    pub format: Format,
    pub slot_id: String,
    /// Only the addresses that may be advertised (PROTOCOL 4.4).
    pub transport: Transport,
    pub intent: Option<Intent>,
}

/// The event that puts us into the call, and that refreshes it.
///
/// `created_at_ms` is the server time of the first event when this is a refresh of a membership in
/// room state, from which `expires` then counts. A sticky membership lasts `expires`.
pub fn join_event(own: &Own, created_at_ms: Option<u64>, expires: Duration) -> Outgoing {
    match own.format {
        Format::Sticky => {
            let mut application = json!({ "type": names::APPLICATION });
            if let Some(intent) = own.intent {
                application["intent"] = json!(match intent {
                    Intent::Audio => "m.audio",
                    Intent::Video => "m.video",
                });
            }
            let content = json!({
                "slot_id": own.slot_id,
                "member": {
                    "id": own.member_id,
                    "membership": "join",
                    "user_id": own.user_id,
                    "device_id": own.device_id,
                },
                "application": application,
                "transports": {
                    "published": [transport_json(&own.transport, names::LIVEKIT.send)],
                    "can_subscribe": [names::LIVEKIT.send],
                },
                names::STICKY_KEY.send: own.member_id,
                names::STICKY_KEY.also: own.member_id,
            });
            Outgoing {
                event_type: names::MEMBER.send.to_owned(),
                place: Place::Sticky { lasts: expires },
                content,
            }
        }
        Format::State => {
            let mut content = json!({
                "application": names::APPLICATION,
                "call_id": "",
                "scope": "m.room",
                "device_id": own.device_id,
                "membershipID": own.member_id,
                "expires": u64::try_from(expires.as_millis()).unwrap_or(u64::MAX),
                "focus_active": { "type": names::LIVEKIT.also, "focus_selection": "multi_sfu" },
                "foci_preferred": [transport_json(&own.transport, names::LIVEKIT.also)],
            });
            if let Some(created) = created_at_ms {
                content["created_ts"] = json!(created);
            }
            if let Some(intent) = own.intent {
                content["m.call.intent"] = json!(match intent {
                    Intent::Audio => "audio",
                    Intent::Video => "video",
                });
            }
            state_event(own, content)
        }
    }
}

/// Adds the room to the transports of a membership in room state, which some clients still read
/// (PROTOCOL 2.1). Other events stay as they are.
pub fn name_room(event: &mut Outgoing, room_id: &str) {
    let foci = event.content.get_mut("foci_preferred");
    for focus in foci.and_then(Value::as_array_mut).into_iter().flatten() {
        focus["livekit_alias"] = json!(room_id);
    }
}

/// The event that takes us out of the call. A sticky one has to last `lasts`, at least as long
/// as the join it replaces.
pub fn leave_event(own: &Own, lasts: Duration) -> Outgoing {
    match own.format {
        Format::Sticky => Outgoing {
            event_type: names::MEMBER.send.to_owned(),
            place: Place::Sticky { lasts },
            content: json!({
                "slot_id": own.slot_id,
                "member": { "id": own.member_id, "membership": "leave" },
                names::STICKY_KEY.send: own.member_id,
                names::STICKY_KEY.also: own.member_id,
            }),
        },
        Format::State => state_event(own, Value::Object(Map::new())),
    }
}

/// Our member id: fresh for every join with sticky events, and `user:device` in room state.
pub fn own_member_id(format: Format, user_id: &str, device_id: &str, random: [u8; 16]) -> String {
    match format {
        Format::Sticky => URL_SAFE_NO_PAD.encode(random),
        Format::State => plain_id(user_id, device_id),
    }
}

/// `user:device`, the member id and media identity of older clients.
pub(crate) fn plain_id(user_id: &str, device_id: &str) -> String {
    format!("{user_id}:{device_id}")
}

fn state_event(own: &Own, content: Value) -> Outgoing {
    Outgoing {
        event_type: names::STATE_MEMBER.to_owned(),
        place: Place::State {
            state_key: format!("_{}_{}_{}", own.user_id, own.device_id, names::APPLICATION),
        },
        content,
    }
}

fn transport_json(transport: &Transport, kind: &str) -> Value {
    let mut object = json!({ "type": kind });
    for (name, value) in [
        ("url", &transport.url),
        ("livekit_service_url", &transport.service_url),
        ("server_name", &transport.server_name),
    ] {
        if let Some(value) = value {
            object[name] = json!(value);
        }
    }
    object
}

/// What the slot events of both spellings say.
struct Slots([Slot; 2]);

impl Slots {
    fn of(room: &CallRoom) -> Self {
        Self([names::ROOM_SLOT, names::ROOM_SLOT_MSC].map(|id| {
            let newest = room
                .events
                .iter()
                .filter(|event| {
                    names::SLOT.is(&event.event_type) && event.state_key.as_deref() == Some(id)
                })
                .max_by_key(|event| (event.origin_server_ts, &event.event_id));
            match newest {
                None => Slot::Missing,
                Some(event) if opens(&event.content, room.encrypted) => Slot::Open,
                Some(_) => Slot::Closed,
            }
        }))
    }

    fn of_id(&self, id: &str) -> Slot {
        self.0[usize::from(id == names::ROOM_SLOT_MSC)]
    }

    fn any_open(&self) -> bool {
        self.0.contains(&Slot::Open)
    }

    /// Whether sticky members of this slot count.
    fn admits(&self, id: &str) -> bool {
        self.any_open() || self.of_id(id) != Slot::Closed
    }
}

/// Whether a slot's content is a valid open slot for calls in such a room.
fn opens(content: &Value, encrypted_room: bool) -> bool {
    let encryption = content["encryption"]["type"].as_str();
    content["status"].as_str() == Some("open")
        && content["application"]["type"].as_str() == Some(names::APPLICATION)
        && (!encrypted_room || encryption.is_some_and(|kind| names::PER_MEMBER.is(kind)))
}

fn sender_is_joined(room: &CallRoom, sender: &str) -> bool {
    sender.len() <= LONGEST_ID
        && room
            .joined
            .as_ref()
            .is_none_or(|joined| joined.contains(sender))
}

/// The sticky memberships that count.
fn sticky_members(room: &CallRoom, slots: &Slots) -> Vec<Member> {
    // One entry per sender and sticky key, whichever name the event type has.
    let mut entries: BTreeMap<(&str, &str), &RoomEvent> = BTreeMap::new();
    for event in &room.events {
        if event.state_key.is_some() || !names::MEMBER.is(&event.event_type) {
            continue;
        }
        let Some(key) = sticky_key(&event.content) else {
            continue;
        };
        let entry = entries.entry((&event.sender, key)).or_insert(event);
        if (entry.origin_server_ts, &entry.event_id) < (event.origin_server_ts, &event.event_id) {
            *entry = event;
        }
    }
    entries
        .into_values()
        .filter(|event| sender_is_joined(room, &event.sender))
        .filter_map(|event| sticky_member(event, room.encrypted))
        .filter(|member| slots.admits(&member.slot_id))
        .collect()
}

/// The sticky key in either spelling; `None` if the two disagree.
fn sticky_key(content: &Value) -> Option<&str> {
    let send = id(content.get(names::STICKY_KEY.send));
    let also = id(content.get(names::STICKY_KEY.also));
    match (send, also) {
        (Some(a), Some(b)) => (a == b).then_some(a),
        (a, b) => a.or(b),
    }
}

fn sticky_member(event: &RoomEvent, encrypted_room: bool) -> Option<Member> {
    let content = &event.content;
    let member = content.get("member")?;
    if member["membership"].as_str() != Some("join")
        || content["application"]["type"].as_str() != Some(names::APPLICATION)
    {
        return None;
    }
    let slot_id = content["slot_id"]
        .as_str()
        .filter(|slot| [names::ROOM_SLOT, names::ROOM_SLOT_MSC].contains(slot))?;
    let claimed_user = member.get("user_id");
    if claimed_user.is_some_and(|user| user.as_str() != Some(&event.sender)) {
        return None;
    }
    let claimed = id(member.get("device_id"));
    let device_id = match &event.origin {
        Origin::Cleartext if encrypted_room => return None,
        Origin::Encrypted {
            device_id: Some(device),
        } => claimed
            .is_none_or(|claimed| claimed == device)
            .then(|| device.clone()),
        Origin::Cleartext | Origin::Encrypted { device_id: None } => claimed.map(str::to_owned),
    };
    let application = &content["application"];
    Some(Member {
        id: id(member.get("id"))?.to_owned(),
        user_id: event.sender.clone(),
        device_id,
        format: Format::Sticky,
        event_id: event.event_id.clone(),
        slot_id: slot_id.to_owned(),
        joined_at_ms: event.origin_server_ts,
        expires_at_ms: None,
        transports: transports(&content["transports"]["published"]),
        intent: intent(&application["intent"]).or_else(|| intent(&application["m.call.intent"])),
        key_type: if event.event_type == names::MEMBER.send {
            names::KEY
        } else {
            // Clients that still use that name only know the older key event.
            names::STATE_KEY
        },
    })
}

/// The memberships in room state, the expired ones included.
fn state_members(room: &CallRoom) -> impl Iterator<Item = Member> {
    room.events
        .iter()
        .filter(|event| {
            event.state_key.is_some()
                && event.event_type == names::STATE_MEMBER
                && sender_is_joined(room, &event.sender)
        })
        .filter_map(state_member)
}

fn state_member(event: &RoomEvent) -> Option<Member> {
    let content = &event.content;
    if content["application"].as_str() != Some(names::APPLICATION)
        || content["call_id"].as_str() != Some("")
        || !content["focus_active"]["type"].is_string()
    {
        return None;
    }
    let device = id(content.get("device_id"))?;
    let member_id = match content.get("membershipID") {
        None => plain_id(&event.sender, device),
        Some(value) if value.as_str() == Some("") => plain_id(&event.sender, device),
        Some(value) => id(Some(value))?.to_owned(),
    };
    // A creation time in the future would keep the membership forever.
    let created = match content.get("created_ts") {
        None => event.origin_server_ts,
        Some(value) => value.as_u64()?.min(event.origin_server_ts),
    };
    let expires = match content.get("expires") {
        None => STATE_EXPIRES_MS,
        Some(value) => value.as_u64()?,
    };
    Some(Member {
        id: member_id,
        user_id: event.sender.clone(),
        device_id: Some(device.to_owned()),
        format: Format::State,
        event_id: event.event_id.clone(),
        slot_id: names::ROOM_SLOT.to_owned(),
        joined_at_ms: created,
        expires_at_ms: Some(created.saturating_add(expires)),
        transports: transports(&content["foci_preferred"]),
        intent: intent(&content["m.call.intent"]),
        key_type: names::STATE_KEY,
    })
}

/// The LiveKit transports of a list, those of the current type first.
fn transports(list: &Value) -> Vec<Transport> {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    [names::LIVEKIT.send, names::LIVEKIT.also]
        .into_iter()
        .flat_map(|kind| {
            list.iter()
                .filter(move |entry| entry["type"].as_str() == Some(kind))
        })
        .filter_map(|entry| {
            let text = |name: &str| {
                entry[name]
                    .as_str()
                    .filter(|text| !text.is_empty() && text.len() <= LONGEST_URL)
                    .map(str::to_owned)
            };
            let transport = Transport {
                url: text("url"),
                service_url: text("livekit_service_url"),
                server_name: text("server_name"),
            };
            (transport.url.is_some() || transport.service_url.is_some()).then_some(transport)
        })
        .take(MOST_TRANSPORTS)
        .collect()
}

fn intent(value: &Value) -> Option<Intent> {
    match value.as_str()? {
        "m.audio" | "audio" => Some(Intent::Audio),
        "m.video" | "video" => Some(Intent::Video),
        _ => None,
    }
}

/// A string that can be an id.
fn id(value: Option<&Value>) -> Option<&str> {
    value?
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= LONGEST_ID)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str = "@alice:example.com";
    const BOB: &str = "@bob:example.com";

    fn event(id: &str, sender: &str, event_type: &str, ts: u64, content: Value) -> RoomEvent {
        RoomEvent {
            event_id: id.into(),
            sender: sender.into(),
            event_type: event_type.into(),
            state_key: None,
            origin_server_ts: ts,
            content,
            origin: Origin::Cleartext,
        }
    }

    fn own(format: Format, user: &str) -> Own {
        Own {
            user_id: user.into(),
            device_id: "DEVICE".into(),
            member_id: own_member_id(format, user, "DEVICE", [7; 16]),
            format,
            slot_id: names::ROOM_SLOT.into(),
            transport: Transport {
                url: Some("wss://sfu.example.com".into()),
                service_url: Some("https://jwt.example.com".into()),
                server_name: None,
            },
            intent: Some(Intent::Video),
        }
    }

    /// What `join_event` of `user` looks like once the room has it.
    fn joined(format: Format, user: &str, ts: u64) -> RoomEvent {
        let out = join_event(&own(format, user), None, Duration::from_secs(3600));
        let mut event = event("$join", user, &out.event_type, ts, out.content);
        event.event_id = format!("$join-{user}");
        if let Place::State { state_key } = out.place {
            event.state_key = Some(state_key);
        }
        event
    }

    fn slot_state(id: &str, content: Value) -> RoomEvent {
        let mut event = event("$slot", ALICE, names::SLOT.send, 1, content);
        event.state_key = Some(id.into());
        event
    }

    fn room(events: Vec<RoomEvent>) -> CallRoom {
        CallRoom {
            encrypted: false,
            events,
            joined: None,
        }
    }

    fn users(present: &Present) -> Vec<&str> {
        present.members.iter().map(|m| m.user_id.as_str()).collect()
    }

    #[test]
    fn reads_what_it_writes() {
        for (format, key_type) in [
            (Format::Sticky, names::KEY),
            (Format::State, names::STATE_KEY),
        ] {
            let room = room(vec![joined(format, ALICE, 1000)]);
            let present = present(&room, 2000);
            let [member] = &present.members[..] else {
                panic!("one member: {present:?}");
            };
            let ours = own(format, ALICE);
            assert_eq!(member.id, ours.member_id);
            assert_eq!(member.device_id.as_deref(), Some("DEVICE"));
            assert_eq!(member.transports, [ours.transport]);
            assert_eq!(member.intent, Some(Intent::Video));
            assert_eq!((member.format, member.key_type), (format, key_type));
            assert_eq!(member.slot_id, names::ROOM_SLOT);
            assert_eq!(member.address().map(|a| a.device_id), Some("DEVICE".into()));
        }
    }

    #[test]
    fn writes_the_state_event_others_expect() {
        let ours = own(Format::State, ALICE);
        let mut out = join_event(&ours, Some(5), Duration::from_secs(14_400));
        name_room(&mut out, "!room:example.com");
        assert_eq!(
            out.place,
            Place::State {
                state_key: "_@alice:example.com_DEVICE_m.call".into()
            }
        );
        assert_eq!(out.content["membershipID"], "@alice:example.com:DEVICE");
        assert_eq!(out.content["expires"], 14_400_000);
        assert_eq!(out.content["created_ts"], 5);
        assert_eq!(out.content["foci_preferred"][0]["type"], "livekit");
        assert_eq!(
            out.content["foci_preferred"][0]["livekit_alias"],
            "!room:example.com"
        );
        assert_eq!(leave_event(&ours, Duration::ZERO).content, json!({}));
    }

    #[test]
    fn a_leave_replaces_the_join() {
        for format in [Format::Sticky, Format::State] {
            let join = joined(format, ALICE, 1000);
            let out = leave_event(&own(format, ALICE), Duration::from_secs(3600));
            let mut leave = join.clone();
            leave.content = out.content;
            leave.origin_server_ts = 2000;
            let events = match format {
                // The sticky map may still hand over both.
                Format::Sticky => vec![leave, join],
                Format::State => vec![leave],
            };
            assert_eq!(present(&room(events), 3000).members, []);
        }
    }

    #[test]
    fn member_ids_are_fresh_only_with_sticky_events() {
        let first = own_member_id(Format::Sticky, ALICE, "D", [1; 16]);
        assert_ne!(first, own_member_id(Format::Sticky, ALICE, "D", [2; 16]));
        assert_eq!(
            own_member_id(Format::State, ALICE, "D", [1; 16]),
            "@alice:example.com:D"
        );
    }

    #[test]
    fn a_state_membership_expires() {
        let mut join = joined(Format::State, ALICE, 1000);
        join.content.as_object_mut().unwrap().remove("expires");
        let room_1 = room(vec![join.clone()]);
        let before = present(&room_1, 14_400_999);
        assert_eq!(users(&before), [ALICE]);
        assert_eq!(before.changes_at_ms, Some(14_401_000));
        assert_eq!(present(&room_1, 14_401_000).members, []);

        join.content["created_ts"] = json!(1000);
        join.content["expires"] = json!(28_800_000);
        join.origin_server_ts = 3_600_000;
        let refreshed = present(&room(vec![join.clone()]), 3_600_000);
        assert_eq!(refreshed.changes_at_ms, Some(28_801_000));

        // A creation time in the future is the event's own.
        join.content["created_ts"] = json!(u64::MAX);
        let clamped = present(&room(vec![join]), 3_600_000);
        assert_eq!(clamped.changes_at_ms, Some(32_400_000));
    }

    #[test]
    fn members_are_in_the_order_they_joined() {
        let events = vec![
            joined(Format::Sticky, ALICE, 2000),
            joined(Format::State, BOB, 1000),
        ];
        assert_eq!(users(&present(&room(events), 3000)), [BOB, ALICE]);
    }

    #[test]
    fn whoever_left_the_room_is_not_in_the_call() {
        let mut room = room(vec![
            joined(Format::Sticky, ALICE, 1),
            joined(Format::State, BOB, 2),
        ]);
        room.joined = Some([BOB.to_owned()].into());
        assert_eq!(users(&present(&room, 3)), [BOB]);
    }

    #[test]
    fn an_encrypted_room_takes_the_device_that_encrypted() {
        let mut join = joined(Format::Sticky, ALICE, 1);
        let read = |join: &RoomEvent| {
            let mut room = room(vec![join.clone()]);
            room.encrypted = true;
            present(&room, 2).members
        };
        assert_eq!(read(&join), [], "cleartext");
        join.origin = Origin::Encrypted {
            device_id: Some("DEVICE".into()),
        };
        assert_eq!(read(&join)[0].device_id.as_deref(), Some("DEVICE"));
        join.origin = Origin::Encrypted {
            device_id: Some("OTHER".into()),
        };
        assert_eq!(read(&join)[0].device_id, None);
        assert_eq!(read(&join)[0].address(), None);
        // State events are never encrypted.
        assert_eq!(read(&joined(Format::State, ALICE, 1)).len(), 1);
    }

    #[test]
    fn the_older_event_type_means_the_older_key_event() {
        let mut join = joined(Format::Sticky, ALICE, 1);
        join.event_type = names::MEMBER.also.into();
        assert_eq!(
            present(&room(vec![join]), 2).members[0].key_type,
            names::STATE_KEY
        );
    }

    #[test]
    fn a_closed_slot_hides_sticky_members_and_a_missing_one_does_not() {
        let events = vec![
            joined(Format::Sticky, ALICE, 1),
            joined(Format::State, BOB, 2),
        ];
        assert_eq!(present(&room(events.clone()), 3).members.len(), 2);
        let mut closed = events.clone();
        closed.push(slot_state(names::ROOM_SLOT, json!({ "status": "closed" })));
        assert_eq!(users(&present(&room(closed), 3)), [BOB]);
        let mut open = events;
        open.push(slot_state(
            names::ROOM_SLOT,
            slot_event(names::ROOM_SLOT, false).content,
        ));
        assert_eq!(present(&room(open), 3).members.len(), 2);
    }

    #[test]
    fn a_slot_is_open_only_as_the_room_needs_it() {
        let mut room = room(Vec::new());
        assert_eq!(slot(&room), (names::ROOM_SLOT.into(), Slot::Missing));
        let plain = slot_event(names::ROOM_SLOT, false).content;
        room.events = vec![slot_state(names::ROOM_SLOT, plain)];
        assert_eq!(slot(&room).1, Slot::Open);
        room.encrypted = true;
        assert_eq!(slot(&room).1, Slot::Closed);
        let sealed = slot_event(names::ROOM_SLOT, true);
        assert_eq!(sealed.content["encryption"]["type"], names::PER_MEMBER.send);
        room.events = vec![slot_state(names::ROOM_SLOT, sealed.content)];
        assert_eq!(slot(&room).1, Slot::Open);
        for content in [
            json!({}),
            json!({ "status": 1 }),
            json!({ "status": "open", "application": "m.call" }),
            json!({ "status": "open", "application": { "type": "m.call" },
                    "encryption": { "type": "m.unknown" } }),
        ] {
            room.events = vec![slot_state(names::ROOM_SLOT, content.clone())];
            assert_eq!(slot(&room).1, Slot::Closed, "{content}");
        }
    }

    #[test]
    fn joins_with_the_spelling_that_is_in_use() {
        let msc = names::ROOM_SLOT_MSC;
        let open = slot_state(msc, slot_event(msc, false).content);
        assert_eq!(slot(&room(vec![open.clone()])), (msc.into(), Slot::Open));
        // Members outweigh the slot: the others only see their own spelling.
        let events = vec![open, joined(Format::Sticky, ALICE, 1)];
        assert_eq!(slot(&room(events)), (names::ROOM_SLOT.into(), Slot::Open));
        let mut join = joined(Format::Sticky, ALICE, 1);
        join.content["slot_id"] = json!(msc);
        assert_eq!(slot(&room(vec![join])), (msc.into(), Slot::Missing));
    }

    #[test]
    fn hostile_memberships_do_not_count() {
        let long = "x".repeat(100_000);
        let sticky = joined(Format::Sticky, ALICE, 1);
        for (path, value) in [
            ("/member/id", json!(long)),
            ("/member/id", json!(7)),
            ("/member/membership", json!("leave")),
            ("/member/user_id", json!(BOB)),
            ("/member/user_id", json!(null)),
            ("/member", json!("join")),
            ("/slot_id", json!("m.call#other")),
            ("/application/type", json!("m.whiteboard")),
            ("/sticky_key", json!("another")),
        ] {
            let mut event = sticky.clone();
            *event.content.pointer_mut(path).unwrap() = value;
            assert_eq!(present(&room(vec![event]), 2).members, [], "{path}");
        }
        let state = joined(Format::State, ALICE, 1);
        for (name, value) in [
            ("application", json!({})),
            ("call_id", json!("breakout")),
            ("device_id", json!("")),
            ("device_id", json!(long)),
            ("membershipID", json!([1])),
            ("expires", json!(1.5)),
            ("expires", json!(-1)),
            ("created_ts", json!("0")),
            ("focus_active", json!(null)),
        ] {
            let mut event = state.clone();
            event.content[name] = value;
            assert_eq!(present(&room(vec![event]), 2).members, [], "{name}");
        }
        for content in [
            json!(null),
            json!([]),
            json!("join"),
            json!({ "memberships": [] }),
        ] {
            let mut event = state.clone();
            event.content = content;
            assert_eq!(present(&room(vec![event]), 2).members, []);
        }
    }

    #[test]
    fn hostile_transports_are_left_out_and_the_current_type_comes_first() {
        let list = json!([
            { "type": "livekit", "url": "wss://old" },
            { "type": "m.livekit", "url": "wss://new" },
            { "type": "m.livekit", "url": 5 },
            { "type": "m.livekit", "url": "x".repeat(10_000) },
            { "type": "other", "url": "wss://other" },
            7,
        ]);
        let urls: Vec<_> = transports(&list)
            .into_iter()
            .map(|t| t.url.unwrap())
            .collect();
        assert_eq!(urls, ["wss://new", "wss://old"]);
        let many = vec![json!({ "type": "livekit", "url": "wss://a" }); 100];
        assert_eq!(transports(&json!(many)).len(), MOST_TRANSPORTS);
        assert_eq!(transports(&json!({ "type": "livekit" })), []);
    }
}
