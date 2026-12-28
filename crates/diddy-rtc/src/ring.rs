//! Who is told that a call starts, and when a call is over (PROTOCOL 5).
//!
//! [`Ring`] is the caller's side. The rest reads and writes the events themselves, for those who
//! are called.

use std::time::Duration;

use serde_json::{Value, json};

use crate::members::Member;
use crate::names;
use crate::port::{Now, Outgoing, Place, RoomEvent};
use crate::view::{CallKind, EndReason, Intent};

/// How long we ring.
pub const LIFETIME: Duration = Duration::from_secs(90);
/// The longest anybody else may make us ring.
pub const MAX_LIFETIME_MS: u64 = 120_000;
/// A sender's clock that is further from the server's than this does not count. The proposal says so
/// of one that is ahead; one that is behind would have nobody ever hear a call from them.
const MOST_OFF_MS: u64 = 20_000;
/// The notification stays a little longer than it is valid.
const STICKS_FOR: Duration = Duration::from_secs(LIFETIME.as_secs() + 20);
const DECLINE_STICKS_FOR: Duration = Duration::from_secs(120);
/// Declines kept while we do not know the id of our notification yet.
const MOST_DECLINES: usize = 8;
const MOST_MENTIONS: usize = 1000;

/// Where the caller's side stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingState {
    Quiet,
    /// A one-to-one call that the other one has not picked up.
    Ringing,
    Over(EndReason),
}

/// An event about our notification to send.
#[derive(Clone, Debug, PartialEq)]
pub enum RingSend {
    /// Its answer goes to [`Ring::sent`] or [`Ring::not_sent`].
    Notification(Outgoing),
    /// Takes the notification back. Nobody waits for its answer.
    Withdrawal(Outgoing),
}

#[derive(Clone, Debug)]
enum Notice {
    None,
    ToSend(Outgoing),
    InFlight,
    Sent(String),
    Failed,
    Withdrawn,
}

/// The ringing of one call of ours, from before we are in it until we have left.
#[derive(Clone, Debug)]
pub struct Ring {
    kind: CallKind,
    announce: bool,
    intent: Option<Intent>,
    slot_id: String,
    own_user: String,
    other: Option<String>,
    joined: bool,
    /// Somebody else is or was in the call.
    came: bool,
    notice: Notice,
    /// When the ring times out.
    deadline: Option<Duration>,
    /// The notification is to be taken back.
    call_off: bool,
    declined: Vec<String>,
    over: Option<EndReason>,
    left: bool,
}

impl Ring {
    /// `announce`: whether we start the call, and so tell the room if nobody is there. `other` is
    /// whom a one-to-one call is with, where that is known.
    pub fn new(
        kind: CallKind,
        announce: bool,
        intent: Option<Intent>,
        slot_id: String,
        own_user: String,
        other: Option<String>,
    ) -> Self {
        Self {
            kind,
            announce,
            intent,
            slot_id,
            own_user,
            other,
            joined: false,
            came: false,
            notice: Notice::None,
            deadline: None,
            call_off: false,
            declined: Vec::new(),
            over: None,
            left: false,
        }
    }

    /// The server took our membership, as `member_event`. Only the first one can ring.
    pub fn joined(&mut self, member_event: &str, now: Now) {
        if self.joined || self.left {
            return;
        }
        self.joined = true;
        if self.announce && !self.came && self.over.is_none() {
            self.notice = Notice::ToSend(self.notification(member_event, now.wall_ms));
            self.deadline = Some(now.running + LIFETIME);
        }
    }

    /// Who is in the call now. Our own devices do not count.
    pub fn members(&mut self, present: &[Member]) {
        let others = present.iter().any(|member| member.user_id != self.own_user);
        if self.left {
            return;
        }
        if others {
            self.came = true;
            self.deadline = None;
        } else if self.came && self.kind == CallKind::Direct {
            self.end(EndReason::OthersLeft);
        }
    }

    /// A decline arrived. It counts if it answers our notification.
    pub fn declined(&mut self, event: &RoomEvent) {
        if event.sender == self.own_user {
            return;
        }
        let Some(Signal::Declined { event_id }) = read(&event.event_type, &event.content) else {
            return;
        };
        if self.declined.len() == MOST_DECLINES {
            self.declined.remove(0);
        }
        self.declined.push(event_id);
        self.heed_declines();
    }

    /// Our notification is in the room.
    pub fn sent(&mut self, event_id: &str) {
        if matches!(self.notice, Notice::InFlight) {
            self.notice = Notice::Sent(event_id.to_owned());
            self.heed_declines();
        }
    }

    /// Our notification could not be sent.
    pub fn not_sent(&mut self) {
        if !matches!(self.notice, Notice::InFlight) {
            return;
        }
        self.notice = Notice::Failed;
        if self.kind == CallKind::Direct && !self.came && !self.left {
            self.end(EndReason::RingNotSent);
        }
    }

    /// Time has passed.
    pub fn time(&mut self, now: Now) {
        if self.deadline.is_none_or(|at| now.running < at) {
            return;
        }
        self.deadline = None;
        self.call_off = true;
        if self.kind == CallKind::Direct {
            self.end(EndReason::Unanswered);
        }
    }

    /// We are leaving.
    pub fn leave(&mut self) {
        self.left = true;
        self.call_off = true;
        self.deadline = None;
    }

    /// The next event to send, if there is one. A withdrawal waits for the answer to the
    /// notification, so that it cannot overtake it.
    pub fn take_send(&mut self) -> Option<RingSend> {
        let called_off = self.call_off && !self.came;
        match &self.notice {
            Notice::ToSend(event) if !self.call_off && self.over.is_none() => {
                let event = event.clone();
                self.notice = Notice::InFlight;
                Some(RingSend::Notification(event))
            }
            Notice::ToSend(_) => {
                self.notice = Notice::None;
                None
            }
            Notice::Sent(_) if called_off => {
                self.notice = Notice::Withdrawn;
                Some(RingSend::Withdrawal(self.withdrawal()))
            }
            _ => None,
        }
    }

    /// Whether the answer to our notification is still out, which a withdrawal would follow.
    pub fn in_flight(&self) -> bool {
        matches!(self.notice, Notice::InFlight)
    }

    pub fn state(&self) -> RingState {
        match self.over {
            Some(reason) => RingState::Over(reason),
            None if self.kind == CallKind::Direct && self.deadline.is_some() => RingState::Ringing,
            None => RingState::Quiet,
        }
    }

    /// When [`Self::time`] has something to do next.
    pub fn next_change(&self) -> Option<Duration> {
        self.deadline
    }

    fn end(&mut self, reason: EndReason) {
        if self.over.is_none() {
            self.over = Some(reason);
        }
    }

    fn heed_declines(&mut self) {
        let Notice::Sent(ours) = &self.notice else {
            return;
        };
        // Who is in the call has accepted it, whatever another device of theirs says.
        if self.kind == CallKind::Direct && !self.came && !self.left && self.declined.contains(ours)
        {
            self.end(EndReason::Declined);
        }
    }

    fn notification(&self, member_event: &str, sender_ts: u64) -> Outgoing {
        let direct = self.kind == CallKind::Direct;
        let other: Vec<&str> = self.other.iter().map(String::as_str).collect();
        let mut content = json!({
            "slot_id": self.slot_id,
            "m.mentions": { "user_ids": if direct { other } else { Vec::new() }, "room": true },
            "notification_type": if direct { "ring" } else { "notification" },
            "m.relates_to": { "rel_type": "m.reference", "event_id": member_event },
            "sender_ts": sender_ts,
            "lifetime": u64::try_from(LIFETIME.as_millis()).unwrap_or(MAX_LIFETIME_MS),
            names::STICKY_KEY.send: self.slot_id,
        });
        if let Some(intent) = self.intent {
            content["m.call.intent"] = json!(match intent {
                Intent::Audio => "audio",
                Intent::Video => "video",
            });
        }
        signal_event(content)
    }

    fn withdrawal(&self) -> Outgoing {
        // Only this spelling: matrix-js-sdk does not take the other one for a withdrawal.
        signal_event(json!({ names::STICKY_KEY.send: self.slot_id }))
    }
}

fn signal_event(content: Value) -> Outgoing {
    Outgoing {
        event_type: names::NOTIFICATION.send.to_owned(),
        place: Place::Sticky { lasts: STICKS_FOR },
        content,
    }
}

/// The event that says we will not answer the notification `event_id`.
pub fn decline_event(event_id: &str) -> Outgoing {
    Outgoing {
        event_type: names::DECLINE.send.to_owned(),
        place: Place::Sticky {
            lasts: DECLINE_STICKS_FOR,
        },
        content: json!({
            "m.relates_to": { "rel_type": "m.reference", "event_id": event_id },
            names::STICKY_KEY.send: event_id,
        }),
    }
}

/// How insistently a notification asks for attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationKind {
    Ring,
    Notification,
}

/// A notification that a call starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// `None` where the sender leaves it to the receiver, as `m.rtc.invite` does.
    pub kind: Option<NotificationKind>,
    pub sender_ts: u64,
    pub lifetime_ms: u64,
    pub mentions_room: bool,
    pub mentioned_users: Vec<String>,
    pub intent: Option<Intent>,
}

impl Notification {
    pub fn mentions(&self, user_id: &str) -> bool {
        self.mentions_room || self.mentioned_users.iter().any(|user| user == user_id)
    }

    /// When it lapses, by the wall clock, or `None` if it already has (PROTOCOL 5.3).
    pub fn expires_at_ms(&self, origin_server_ts: u64, now_ms: u64) -> Option<u64> {
        let start = if self.sender_ts.abs_diff(origin_server_ts) > MOST_OFF_MS {
            origin_server_ts
        } else {
            self.sender_ts
        };
        let end = start
            .saturating_add(self.lifetime_ms.min(MAX_LIFETIME_MS))
            .min(now_ms.saturating_add(MAX_LIFETIME_MS));
        (end > now_ms).then_some(end)
    }
}

/// What an event says about ringing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    Notification(Notification),
    /// The sender took their notification back.
    Withdrawn,
    /// The sender will not answer the notification `event_id`.
    Declined {
        event_id: String,
    },
}

/// Whether events of this type can say something about ringing.
pub fn is_signal(event_type: &str) -> bool {
    is_notification(event_type) || names::DECLINE.is(event_type)
}

/// Whether events of this type can say that a call starts.
pub fn is_notification(event_type: &str) -> bool {
    names::NOTIFICATION.is(event_type) || event_type == names::INVITE
}

/// Reads a notification, its withdrawal or a decline. `None` for anything else, the
/// notifications of other applications among it.
pub fn read(event_type: &str, content: &Value) -> Option<Signal> {
    if names::DECLINE.is(event_type) {
        let relation = content.get("m.relates_to")?;
        if relation["rel_type"].as_str() != Some("m.reference") {
            return None;
        }
        return Some(Signal::Declined {
            event_id: relation["event_id"].as_str()?.to_owned(),
        });
    }
    if !is_notification(event_type) {
        return None;
    }
    // The proposal nested the fields under `application` once; clients put them on top.
    let application = content.get("application");
    let field = |name: &str| {
        content
            .get(name)
            .or_else(|| application.and_then(|application| application.get(name)))
    };
    let Some(sender_ts) = field("sender_ts") else {
        let sticky = [names::STICKY_KEY.send, names::STICKY_KEY.also]
            .iter()
            .any(|key| content.get(key).is_some());
        let bare = field("lifetime").is_none() && field("notification_type").is_none();
        return (sticky && bare).then_some(Signal::Withdrawn);
    };
    let slot = content.get("slot_id").and_then(Value::as_str);
    let other_slot = slot.is_some_and(|slot| !slot.starts_with("m.call#"));
    let other_application = application
        .and_then(|application| application.get("type"))
        .is_some_and(|kind| kind.as_str() != Some(names::APPLICATION));
    if other_slot || other_application {
        return None;
    }
    let kind = match field("notification_type").map(Value::as_str) {
        Some(Some("ring")) => Some(NotificationKind::Ring),
        Some(Some("notification")) => Some(NotificationKind::Notification),
        // Only the form that names a slot may leave it out.
        None if slot.is_some() => None,
        _ => return None,
    };
    let mentions = content.get("m.mentions");
    Some(Signal::Notification(Notification {
        kind,
        sender_ts: sender_ts.as_u64()?,
        lifetime_ms: field("lifetime")?.as_u64()?,
        mentions_room: mentions.is_some_and(|m| m["room"].as_bool() == Some(true)),
        mentioned_users: mentions
            .and_then(|m| m["user_ids"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(MOST_MENTIONS)
            .map(str::to_owned)
            .collect(),
        intent: match field("m.call.intent").and_then(Value::as_str) {
            Some("audio") => Some(Intent::Audio),
            Some("video") => Some(Intent::Video),
            _ => None,
        },
    }))
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::Origin;

    const ME: &str = "@me:example.org";
    const BOB: &str = "@bob:example.org";

    fn ring(kind: CallKind, intent: Option<Intent>) -> Ring {
        Ring::new(
            kind,
            true,
            intent,
            names::ROOM_SLOT.into(),
            ME.into(),
            Some(BOB.into()),
        )
    }

    fn at(seconds: u64) -> Now {
        Now {
            running: Duration::from_secs(seconds),
            wall_ms: 1_000_000 + seconds * 1000,
        }
    }

    fn notification(ring: &mut Ring) -> Outgoing {
        ring.joined("$member", at(0));
        match ring.take_send() {
            Some(RingSend::Notification(event)) => event,
            other => panic!("no notification: {other:?}"),
        }
    }

    #[test]
    fn a_direct_call_rings_the_other_one() {
        let mut ring = ring(CallKind::Direct, Some(Intent::Video));
        let event = notification(&mut ring);
        assert_eq!(event.event_type, "org.matrix.msc4075.rtc.notification");
        assert_eq!(
            event.place,
            Place::Sticky {
                lasts: Duration::from_secs(110)
            }
        );
        assert_eq!(
            event.content,
            json!({
                "slot_id": "m.call#ROOM",
                "m.mentions": { "user_ids": [BOB], "room": true },
                "notification_type": "ring",
                "m.relates_to": { "rel_type": "m.reference", "event_id": "$member" },
                "sender_ts": 1_000_000,
                "lifetime": 90_000,
                "m.call.intent": "video",
                "msc4354_sticky_key": "m.call#ROOM",
            })
        );
        assert_eq!(ring.state(), RingState::Ringing);
        assert_eq!(ring.next_change(), Some(LIFETIME));
    }

    #[test]
    fn a_group_is_only_notified_and_hears_of_the_withdrawal() {
        let mut ring = ring(CallKind::Group, None);
        let event = notification(&mut ring);
        assert_eq!(event.content["notification_type"], "notification");
        assert_eq!(event.content["m.mentions"]["user_ids"], json!([]));
        assert_eq!(ring.state(), RingState::Quiet);
        ring.sent("$ring");
        ring.time(at(90));
        let Some(RingSend::Withdrawal(withdrawal)) = ring.take_send() else {
            panic!("no withdrawal");
        };
        assert_eq!(
            withdrawal.content,
            json!({ "msc4354_sticky_key": "m.call#ROOM" })
        );
        assert_eq!(
            read(&withdrawal.event_type, &withdrawal.content),
            Some(Signal::Withdrawn)
        );
        assert_eq!(ring.state(), RingState::Quiet);
    }

    #[test]
    fn what_we_send_is_read_back() {
        let mut ring = ring(CallKind::Direct, Some(Intent::Audio));
        let event = notification(&mut ring);
        let Some(Signal::Notification(read_back)) = read(&event.event_type, &event.content) else {
            panic!("not read");
        };
        assert_eq!(read_back.kind, Some(NotificationKind::Ring));
        assert_eq!(read_back.intent, Some(Intent::Audio));
        assert_eq!(
            (read_back.sender_ts, read_back.lifetime_ms),
            (1_000_000, 90_000)
        );
        assert!(read_back.mentions(ME) && read_back.mentions(BOB));

        let decline = decline_event("$ring");
        assert_eq!(
            read(&decline.event_type, &decline.content),
            Some(Signal::Declined {
                event_id: "$ring".into()
            })
        );
    }

    #[test]
    fn a_decline_of_another_notification_is_not_ours() {
        let mut ring = ring(CallKind::Direct, None);
        notification(&mut ring);
        ring.sent("$ring");
        let decline = |sender: &str, id: &str| {
            let out = decline_event(id);
            RoomEvent {
                event_id: "$d".into(),
                sender: sender.into(),
                event_type: out.event_type,
                state_key: None,
                origin_server_ts: 0,
                content: out.content,
                origin: Origin::Cleartext,
            }
        };
        ring.declined(&decline(BOB, "$other"));
        ring.declined(&decline(ME, "$ring"));
        assert_eq!(ring.state(), RingState::Ringing);
        ring.declined(&decline(BOB, "$ring"));
        assert_eq!(ring.state(), RingState::Over(EndReason::Declined));
    }

    #[test]
    fn answering_does_not_ring() {
        let mut ring = Ring::new(
            CallKind::Direct,
            false,
            None,
            names::ROOM_SLOT.into(),
            ME.into(),
            None,
        );
        ring.joined("$member", at(0));
        assert_eq!(ring.take_send(), None);
        assert_eq!(ring.state(), RingState::Quiet);
        assert_eq!(ring.next_change(), None);
    }

    fn told(sender_ts: u64, lifetime_ms: u64) -> Notification {
        Notification {
            kind: Some(NotificationKind::Ring),
            sender_ts,
            lifetime_ms,
            mentions_room: false,
            mentioned_users: Vec::new(),
            intent: None,
        }
    }

    #[test]
    fn a_ring_ends_as_the_vectors_say() {
        let end =
            |sender_ts, lifetime| told(sender_ts, lifetime).expires_at_ms(1_000_000, 1_010_000);
        assert_eq!(end(1_000_500, 90_000), Some(1_090_500));
        assert_eq!(end(1_020_000, 90_000), Some(1_110_000));
        assert_eq!(end(1_020_001, 90_000), Some(1_090_000));
        // A clock that is ten minutes slow: the server's time counts.
        assert_eq!(end(400_000, 90_000), Some(1_090_000));
        assert_eq!(end(1_000_500, 600_000), Some(1_120_500));
        assert_eq!(end(u64::MAX, u64::MAX), Some(1_120_000));
    }

    #[test]
    fn reads_the_other_shapes() {
        let nested = json!({
            "application": {
                "type": "m.call", "notification_type": "ring",
                "sender_ts": 5, "lifetime": 30_000,
            },
            "m.mentions": { "user_ids": [ME, 7] },
        });
        let Some(Signal::Notification(read_nested)) = read(names::INVITE, &nested) else {
            panic!("not read");
        };
        assert!(read_nested.mentions(ME) && !read_nested.mentions(BOB));
        let invite = json!({ "slot_id": "m.call#ROOM", "sender_ts": 5, "lifetime": 30_000 });
        let Some(Signal::Notification(read_invite)) = read("m.rtc.notification", &invite) else {
            panic!("not read");
        };
        assert_eq!(read_invite.kind, None);
    }

    #[test]
    fn ignores_what_is_no_call() {
        let base = json!({ "sender_ts": 5, "lifetime": 30_000, "notification_type": "ring" });
        for (name, value) in [
            ("notification_type", json!("shout")),
            ("notification_type", json!(1)),
            ("sender_ts", json!(1.5)),
            ("sender_ts", json!("5")),
            ("lifetime", json!(-1)),
            ("lifetime", json!(null)),
            ("application", json!({ "type": "m.whiteboard" })),
            ("slot_id", json!("m.whiteboard#ROOM")),
        ] {
            let mut content = base.clone();
            content[name] = value;
            assert_eq!(read(names::NOTIFICATION.send, &content), None, "{content}");
        }
        for content in [json!(null), json!([]), json!({}), json!({ "sender_ts": 5 })] {
            assert_eq!(read(names::NOTIFICATION.send, &content), None, "{content}");
        }
        let annotation =
            json!({ "m.relates_to": { "rel_type": "m.annotation", "event_id": "$r" } });
        assert_eq!(read(names::DECLINE.send, &annotation), None);
        assert_eq!(read("m.room.message", &base), None);
        assert!(is_signal(names::DECLINE.also) && !is_signal("m.room.message"));
    }
}
