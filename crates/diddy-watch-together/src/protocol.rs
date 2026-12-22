//! The small message the call members send each other (wire format shared with the previous
//! client). It travels as a short-lived to-device message to the devices in the call, never as
//! a room event. Everything here is pure: the clock and the random numbers come in as arguments.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::youtube::{MAX_START, is_video_id};

/// To-device event type.
pub const WATCH_EVENT: &str = "app.diddy.watch_together";
pub const WATCH_VERSION: u64 = 1;
pub const MIN_RATE: f64 = 0.25;
pub const MAX_RATE: f64 = 2.0;
const MAX_SEQ: u64 = 1_000_000_000_000;
/// Messages whose clock is further off than this get the receive time instead (ms).
pub const MAX_CLOCK_SKEW_MS: u64 = 60_000;

const SESSION_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Playback {
    Playing,
    Paused,
    Stopped,
}

impl Playback {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "playing" => Some(Self::Playing),
            "paused" => Some(Self::Paused),
            "stopped" => Some(Self::Stopped),
            _ => None,
        }
    }
}

/// The shared state of the video in one call.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedWatch {
    /// Random id of one "watch together" run (a new video starts a new session).
    pub session: String,
    pub video_id: String,
    pub state: Playback,
    /// Position in seconds at `ts`.
    pub position: f64,
    pub rate: f64,
    /// The sender's wall clock (ms since the epoch) at which `position` was right.
    pub ts: u64,
    /// Grows with every change; the highest wins (ties: the larger author).
    pub seq: u64,
    /// Who made this change, whoever passed it on.
    pub author: CallDevice,
}

impl SharedWatch {
    /// Something is on: not stopped.
    pub fn is_running(&self) -> bool {
        self.state != Playback::Stopped
    }
}

/// The part of a state that a local change can set.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SharedPatch {
    pub state: Option<Playback>,
    pub position: Option<f64>,
    pub rate: Option<f64>,
}

impl SharedPatch {
    pub fn state(state: Playback) -> Self {
        Self {
            state: Some(state),
            ..Self::default()
        }
    }

    pub fn position(position: f64) -> Self {
        Self {
            position: Some(position),
            ..Self::default()
        }
    }

    pub fn rate(rate: f64) -> Self {
        Self {
            rate: Some(rate),
            ..Self::default()
        }
    }

    pub fn state_at(state: Playback, position: f64) -> Self {
        Self {
            state: Some(state),
            position: Some(position),
            rate: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StateMessage {
    pub room: String,
    pub session: String,
    pub video_id: String,
    pub state: Playback,
    pub position: f64,
    pub rate: f64,
    pub ts: u64,
    pub seq: u64,
    /// Who made the change; the previous client does not say.
    pub author: Option<CallDevice>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WatchMessage {
    State(StateMessage),
    /// A late joiner asks for the current state.
    Request {
        room: String,
    },
}

impl WatchMessage {
    pub fn room(&self) -> &str {
        match self {
            Self::State(state) => &state.room,
            Self::Request { room } => room,
        }
    }
}

fn valid_room(room: &str) -> bool {
    let mut chars = room.chars();
    chars.next() == Some('!') && {
        let rest = chars.as_str();
        let length = rest.chars().count();
        (1..=254).contains(&length) && !rest.chars().any(char::is_whitespace)
    }
}

fn valid_session(session: &str) -> bool {
    (8..=32).contains(&session.len()) && session.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|number| number.is_finite())
}

/// A JSON number that is a whole number in `0..=max` (JavaScript's `Number.isSafeInteger`).
fn whole(value: Option<&Value>, max: u64) -> Option<u64> {
    let value = value?;
    if let Some(number) = value.as_u64() {
        return (number <= max).then_some(number);
    }
    let number = value.as_f64()?;
    (number.is_finite() && number >= 0.0 && number.fract() == 0.0 && number <= max as f64)
        .then_some(number as u64)
}

/// Validates the content of an incoming message; anything malformed gives `None`.
pub fn parse_watch_message(content: &Value) -> Option<WatchMessage> {
    let content = content.as_object()?;
    if content.get("v")?.as_u64()? != WATCH_VERSION {
        return None;
    }
    let room = content.get("room_id")?.as_str()?;
    if !valid_room(room) {
        return None;
    }
    let room = room.to_owned();
    match content.get("kind")?.as_str()? {
        "request" => return Some(WatchMessage::Request { room }),
        "state" => {}
        _ => return None,
    }
    let session = content.get("session")?.as_str()?;
    if !valid_session(session) {
        return None;
    }
    let video_id = content.get("video_id")?.as_str()?;
    if !is_video_id(video_id) {
        return None;
    }
    let state = Playback::parse(content.get("state")?.as_str()?)?;
    let position = finite(content.get("position"))?;
    if !(0.0..=MAX_START).contains(&position) {
        return None;
    }
    let rate = finite(content.get("rate"))?;
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return None;
    }
    let ts = finite(content.get("ts"))?;
    if ts <= 0.0 || ts > 1e14 {
        return None;
    }
    let seq = whole(content.get("seq"), MAX_SEQ)?;
    let text = |key: &str| content.get(key).and_then(Value::as_str).map(str::to_owned);
    let author = text("author").zip(text("author_device"));
    Some(WatchMessage::State(StateMessage {
        room,
        session: session.to_owned(),
        video_id: video_id.to_owned(),
        state,
        position,
        rate,
        ts: ts as u64,
        seq,
        author: author.map(|(user_id, device_id)| CallDevice { user_id, device_id }),
    }))
}

/// The wire format of a shared state (the to-device content). The previous client skips the
/// author.
pub fn state_content(room: &str, shared: &SharedWatch) -> Value {
    json!({
        "v": WATCH_VERSION,
        "kind": "state",
        "room_id": room,
        "session": shared.session,
        "video_id": shared.video_id,
        "state": shared.state.as_str(),
        "position": (shared.position * 1000.0).round() / 1000.0,
        "rate": shared.rate,
        "ts": shared.ts,
        "seq": shared.seq,
        "author": shared.author.user_id,
        "author_device": shared.author.device_id,
    })
}

pub fn request_content(room: &str) -> Value {
    json!({"v": WATCH_VERSION, "kind": "request", "room_id": room})
}

/// Turns a received state message into the shared state; a clock far off is replaced by `now`.
/// A message that names no author is by its sender, on a device we do not know.
pub fn from_message(message: StateMessage, sender: &str, now: u64) -> SharedWatch {
    let skewed = message.ts > now || now - message.ts > MAX_CLOCK_SKEW_MS;
    SharedWatch {
        session: message.session,
        video_id: message.video_id,
        state: message.state,
        position: message.position,
        rate: message.rate,
        ts: if skewed { now } else { message.ts },
        seq: message.seq,
        author: message.author.unwrap_or_else(|| CallDevice {
            user_id: sender.to_owned(),
            device_id: String::new(),
        }),
    }
}

/// Last writer wins: a higher seq, or the same seq from the larger author (user, then device).
/// Everybody has to decide a tie the same way, so nothing counts that depends on who tells us.
pub fn is_newer(next: &SharedWatch, current: Option<&SharedWatch>) -> bool {
    let Some(current) = current else {
        return true;
    };
    if next.seq != current.seq {
        return next.seq > current.seq;
    }
    // Same author, same seq: a repeated message is no change.
    next.author > current.author
}

/// Where the video should be now (seconds).
pub fn expected_position(shared: &SharedWatch, now: u64) -> f64 {
    if shared.state != Playback::Playing {
        return shared.position;
    }
    let elapsed = now.saturating_sub(shared.ts) as f64 / 1000.0;
    (shared.position + elapsed * shared.rate).min(MAX_START)
}

/// The same state, restated at `now` (for answers to late joiners).
pub fn rebase(shared: &SharedWatch, now: u64) -> SharedWatch {
    SharedWatch {
        position: expected_position(shared, now),
        ts: now,
        ..shared.clone()
    }
}

/// A local change: one higher than everything seen so far.
pub fn next_change(
    current: &SharedWatch,
    patch: SharedPatch,
    author: &CallDevice,
    now: u64,
) -> SharedWatch {
    let rebased = rebase(current, now);
    SharedWatch {
        state: patch.state.unwrap_or(rebased.state),
        position: patch
            .position
            .unwrap_or(rebased.position)
            .clamp(0.0, MAX_START),
        rate: patch.rate.unwrap_or(current.rate).clamp(MIN_RATE, MAX_RATE),
        ts: now,
        seq: current.seq + 1,
        author: author.clone(),
        ..rebased
    }
}

/// A random session id (letters and digits). `pick(n)` returns a number below `n`.
pub fn new_session_id(mut pick: impl FnMut(usize) -> usize) -> String {
    (0..16)
        .map(|_| char::from(SESSION_CHARS[pick(SESSION_CHARS.len()) % SESSION_CHARS.len()]))
        .collect()
}

pub fn start_watch(
    video_id: &str,
    start: f64,
    previous: Option<&SharedWatch>,
    author: &CallDevice,
    now: u64,
    pick: impl FnMut(usize) -> usize,
) -> SharedWatch {
    SharedWatch {
        session: new_session_id(pick),
        video_id: video_id.to_owned(),
        state: Playback::Playing,
        position: start.clamp(0.0, MAX_START),
        rate: 1.0,
        ts: now,
        seq: previous.map_or(0, |p| p.seq) + 1,
        author: author.clone(),
    }
}

/// One device of a call member.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallDevice {
    pub user_id: String,
    pub device_id: String,
}

/// A watch message of the call's room and who sent it (as the event says; for an encrypted
/// event that is the verified sender of the decrypted one).
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub sender: String,
    pub message: WatchMessage,
}

impl Incoming {
    /// Reads a call message's `content`; `None` unless it is a valid watch message of `room`.
    pub fn parse(sender: &str, content: &str, room: &str) -> Option<Self> {
        let content: Value = serde_json::from_str(content).ok()?;
        let message = parse_watch_message(&content)?;
        (message.room() == room).then(|| Self {
            sender: sender.to_owned(),
            message,
        })
    }
}

/// Whether `sender` may change the shared state: a participant of the call (any device).
pub fn is_call_participant(participants: &[CallDevice], sender: &str) -> bool {
    participants.iter().any(|device| device.user_id == sender)
}

/// The devices a message goes to: the call's devices except this very one (other devices of
/// the same user do get it).
pub fn recipients(participants: &[CallDevice], own: &CallDevice) -> Vec<CallDevice> {
    let mut devices: Vec<CallDevice> = participants
        .iter()
        .filter(|device| *device != own)
        .cloned()
        .collect();
    devices.sort();
    devices.dedup();
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> SharedWatch {
        SharedWatch {
            session: "AbCdEfGh12345678".into(),
            video_id: "dQw4w9WgXcQ".into(),
            state: Playback::Playing,
            position: 10.0,
            rate: 1.0,
            ts: 1_000_000,
            seq: 3,
            author: by("@a:x"),
        }
    }

    fn by(user: &str) -> CallDevice {
        device(user, "A")
    }

    fn content() -> Value {
        state_content("!room:x", &shared())
    }

    #[test]
    fn a_state_survives_the_wire() {
        let Some(WatchMessage::State(msg)) = parse_watch_message(&content()) else {
            panic!("not a state");
        };
        assert_eq!(from_message(msg, "@a:x", 1_000_500), shared());
    }

    #[test]
    fn the_wire_format_is_the_old_clients_plus_the_author() {
        let mut state = shared();
        state.position = 1.23456;
        assert_eq!(
            state_content("!r:x", &state),
            json!({"v":1,"kind":"state","room_id":"!r:x","session":"AbCdEfGh12345678",
                   "video_id":"dQw4w9WgXcQ","state":"playing","position":1.235,"rate":1.0,
                   "ts":1_000_000,"seq":3,
                   "author":"@a:x","author_device":"A"})
        );
        assert_eq!(
            request_content("!r:x"),
            json!({"v":1,"kind":"request","room_id":"!r:x"})
        );
    }

    #[test]
    fn requests_parse() {
        assert_eq!(
            parse_watch_message(&request_content("!r:x")),
            Some(WatchMessage::Request {
                room: "!r:x".into()
            })
        );
    }

    #[test]
    fn malformed_messages_are_dropped() {
        let broken = |key: &str, value: Value| {
            let mut c = content();
            c[key] = value;
            parse_watch_message(&c)
        };
        assert!(parse_watch_message(&json!([1])).is_none());
        assert!(parse_watch_message(&json!("x")).is_none());
        assert!(broken("v", json!(2)).is_none());
        assert!(broken("room_id", json!("room:x")).is_none());
        assert!(broken("room_id", json!("!")).is_none());
        assert!(broken("room_id", json!("!a b")).is_none());
        assert!(broken("room_id", json!(5)).is_none());
        assert!(broken("kind", json!("other")).is_none());
        assert!(broken("session", json!("short")).is_none());
        assert!(broken("session", json!("has space 12345")).is_none());
        assert!(broken("session", json!("A".repeat(33))).is_none());
        assert!(broken("video_id", json!("tooShort")).is_none());
        assert!(broken("state", json!("rewinding")).is_none());
        assert!(broken("position", json!(-1)).is_none());
        assert!(broken("position", json!(86_401)).is_none());
        assert!(broken("position", json!("3")).is_none());
        assert!(broken("rate", json!(0.1)).is_none());
        assert!(broken("rate", json!(2.5)).is_none());
        assert!(broken("ts", json!(0)).is_none());
        assert!(broken("ts", json!(1e15)).is_none());
        assert!(broken("seq", json!(-1)).is_none());
        assert!(broken("seq", json!(1.5)).is_none());
        assert!(broken("seq", json!(2e12)).is_none());
        assert!(broken("seq", Value::Null).is_none());
        assert!(broken("position", json!(86_400)).is_some());
        assert!(broken("rate", json!(0.25)).is_some());
        assert!(broken("rate", json!(2)).is_some());
        assert!(broken("seq", json!(4.0)).is_some());
    }

    /// Who passes a state on must not matter, or a late joiner decides a tie differently.
    #[test]
    fn the_author_stays_whoever_passes_it_on() {
        let author = |content: &Value, sender| match parse_watch_message(content) {
            Some(WatchMessage::State(message)) => from_message(message, sender, 1_000_500).author,
            other => panic!("not a state: {other:?}"),
        };
        assert_eq!(author(&content(), "@b:x"), by("@a:x"));
        // The previous client names none.
        let mut old = content();
        old.as_object_mut().unwrap().remove("author");
        assert_eq!(author(&old, "@b:x"), device("@b:x", ""));
    }

    #[test]
    fn a_far_off_clock_is_replaced_by_the_receive_time() {
        let msg = |ts| StateMessage {
            room: "!r:x".into(),
            session: "AbCdEfGh12345678".into(),
            video_id: "dQw4w9WgXcQ".into(),
            state: Playback::Paused,
            position: 1.0,
            rate: 1.0,
            ts,
            seq: 1,
            author: None,
        };
        let now = 10_000_000;
        assert_eq!(
            from_message(msg(now - 59_000), "@a:x", now).ts,
            now - 59_000
        );
        assert_eq!(from_message(msg(now - 61_000), "@a:x", now).ts, now);
        assert_eq!(from_message(msg(now + 1), "@a:x", now).ts, now);
    }

    #[test]
    fn the_last_writer_wins() {
        let a = shared();
        let mut higher = a.clone();
        higher.seq = 4;
        higher.author = by("@a:x");
        assert!(is_newer(&a, None));
        assert!(is_newer(&higher, Some(&a)));
        assert!(!is_newer(&a, Some(&higher)));
        let mut tie = a.clone();
        for author in [by("@b:x"), device("@a:x", "B")] {
            tie.author = author;
            assert!(is_newer(&tie, Some(&a)));
            assert!(!is_newer(&a, Some(&tie)));
        }
        assert!(!is_newer(&a, Some(&a)));
    }

    #[test]
    fn the_expected_position_moves_only_while_playing() {
        let mut s = shared();
        assert_eq!(expected_position(&s, 1_004_000), 14.0);
        s.rate = 2.0;
        assert_eq!(expected_position(&s, 1_004_000), 18.0);
        // a clock that runs backwards never rewinds the video
        assert_eq!(expected_position(&s, 900_000), 10.0);
        s.position = 86_399.0;
        assert_eq!(expected_position(&s, 1_100_000), MAX_START);
        s.state = Playback::Paused;
        assert_eq!(expected_position(&s, 1_004_000), 86_399.0);
    }

    #[test]
    fn rebasing_keeps_the_meaning() {
        let r = rebase(&shared(), 1_002_000);
        assert_eq!(r.position, 12.0);
        assert_eq!(r.ts, 1_002_000);
        assert_eq!(r.seq, 3);
        assert_eq!(
            expected_position(&r, 1_005_000),
            expected_position(&shared(), 1_005_000)
        );
    }

    #[test]
    fn a_change_is_one_higher_and_clamped() {
        let s = shared();
        let paused = next_change(
            &s,
            SharedPatch::state(Playback::Paused),
            &by("@b:x"),
            1_003_000,
        );
        assert_eq!(paused.state, Playback::Paused);
        assert_eq!(paused.position, 13.0);
        assert_eq!(
            (paused.seq, paused.ts, paused.author),
            (4, 1_003_000, by("@b:x"))
        );
        let seeked = next_change(&s, SharedPatch::position(50.0), &by("@b:x"), 1_003_000);
        assert_eq!((seeked.position, seeked.state), (50.0, Playback::Playing));
        assert_eq!(
            next_change(&s, SharedPatch::rate(9.0), &by("@b:x"), 1).rate,
            MAX_RATE
        );
        assert_eq!(
            next_change(&s, SharedPatch::rate(0.0), &by("@b:x"), 1).rate,
            MIN_RATE
        );
        assert_eq!(
            next_change(&s, SharedPatch::position(-4.0), &by("@b:x"), 1).position,
            0.0
        );
        let stopped = next_change(
            &s,
            SharedPatch::state(Playback::Stopped),
            &by("@b:x"),
            1_003_000,
        );
        assert!(!stopped.is_running());
    }

    #[test]
    fn a_session_id_is_sixteen_letters_and_digits() {
        let mut n = 0;
        let id = new_session_id(|len| {
            n += 7;
            n % len
        });
        assert_eq!(id.len(), 16);
        assert!(valid_session(&id));
        let again = new_session_id(|_| 0);
        assert_eq!(again, "A".repeat(16));
    }

    #[test]
    fn starting_a_video_begins_a_new_session() {
        let first = start_watch("dQw4w9WgXcQ", 30.0, None, &by("@a:x"), 5, |_| 1);
        assert_eq!(
            (first.seq, first.state, first.position, first.rate),
            (1, Playback::Playing, 30.0, 1.0)
        );
        let second = start_watch(
            "dQw4w9WgXcQ",
            999_999.0,
            Some(&shared()),
            &by("@a:x"),
            5,
            |_| 2,
        );
        assert_eq!(second.seq, 4);
        assert_eq!(second.position, MAX_START);
        assert_ne!(first.session, second.session);
    }

    fn device(user: &str, device: &str) -> CallDevice {
        CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        }
    }

    #[test]
    fn only_watch_messages_of_the_room_are_taken() {
        let request = request_content("!r:x").to_string();
        let ok = Incoming::parse("@a:x", &request, "!r:x").unwrap();
        assert_eq!(ok.sender, "@a:x");
        assert_eq!(
            ok.message,
            WatchMessage::Request {
                room: "!r:x".into()
            }
        );
        assert!(Incoming::parse("@a:x", &request, "!other:x").is_none());
        assert!(Incoming::parse("@a:x", r#"{"v":1}"#, "!r:x").is_none());
        assert!(Incoming::parse("@a:x", "not json", "!r:x").is_none());
    }

    #[test]
    fn only_call_participants_may_send() {
        let devices = [device("@a:x", "1"), device("@b:x", "2")];
        assert!(is_call_participant(&devices, "@b:x"));
        assert!(!is_call_participant(&devices, "@c:x"));
        assert!(!is_call_participant(&[], "@a:x"));
    }

    #[test]
    fn recipients_skip_only_this_device() {
        let devices = [
            device("@me:x", "PHONE"),
            device("@me:x", "LAPTOP"),
            device("@b:x", "2"),
            device("@b:x", "2"),
        ];
        assert_eq!(
            recipients(&devices, &device("@me:x", "LAPTOP")),
            [device("@b:x", "2"), device("@me:x", "PHONE")]
        );
    }
}
