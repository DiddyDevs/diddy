//! What a call looks like from outside.

use crate::media::StreamKind;

/// Whom a call is with, which decides whether it rings and when it is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallKind {
    /// A one-to-one chat: rings, and ends when it is declined, unanswered or the other one leaves.
    Direct,
    Group,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Intent {
    Audio,
    Video,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallStatus {
    Connecting,
    /// Our side is up, and the other one has not picked up yet.
    Ringing,
    Connected,
    /// Was connected, and is trying to be again.
    Reconnecting,
    Ended(EndReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Left,
    Declined,
    Unanswered,
    /// The other side could not be told that we call.
    RingNotSent,
    OthersLeft,
    SlotClosed,
    /// Was connected, and could not get back in time.
    ConnectionLost,
    /// The media server or the one that gives out its tokens turned us away.
    Refused,
    /// Never reached the media server.
    Unreachable,
    /// No way to get a token that this homeserver knows.
    Unsupported,
    /// The homeserver names no media server.
    NoMediaServer,
    /// Our membership could not be written into the room.
    NotAllowed,
    /// The room has no call yet, and we may not open one.
    MayNotStart,
}

/// Why a media key was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyRefusal {
    /// Its device is not one we exchange keys with (see the driver's trust setting).
    NotTrusted,
    /// It came unencrypted.
    Cleartext,
    /// It is for a member that belongs to another user or device.
    NotTheirs,
}

/// Why what somebody sends cannot be seen or heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Undecryptable {
    /// It is not encrypted, although the call is. It is not played.
    Cleartext,
    MissingKey,
    BadKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    pub kind: StreamKind,
    pub muted: bool,
}

/// One device in the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    pub member_id: String,
    pub user_id: String,
    pub device_id: Option<String>,
    pub is_local: bool,
    /// Whether they are on a media server we reach.
    pub connected: bool,
    pub undecryptable: Option<Undecryptable>,
    pub streams: Vec<Stream>,
    pub hand_raised_at_ms: Option<u64>,
}

/// What happens in a call besides changes of its status and participants.
#[derive(Clone, Debug, PartialEq)]
pub enum CallEvent {
    /// Everybody who speaks now, with how loud from 0 to 1.
    Speaking(Vec<(String, f32)>),
    /// A media key of this member was taken.
    KeyTaken {
        member_id: String,
    },
    KeyRefused {
        member_id: String,
        why: KeyRefusal,
    },
    /// Whether what they send can be decrypted changed.
    Decrypting {
        member_id: String,
        problem: Option<Undecryptable>,
    },
    Reaction {
        member_id: String,
        emoji: String,
    },
}
