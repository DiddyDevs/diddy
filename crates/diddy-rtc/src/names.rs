//! Names on the wire. The proposals are half way from unstable to final names, so most things
//! have two: [`Name::send`] is what clients understand today, and both are read.
//! PROTOCOL.md 0.2 has the sources.

/// An event type with its final and its unstable spelling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name {
    /// The one we send.
    pub send: &'static str,
    /// The other one, which is read as well.
    pub also: &'static str,
}

impl Name {
    pub fn is(&self, name: &str) -> bool {
        name == self.send || name == self.also
    }

    pub fn both(&self) -> [&'static str; 2] {
        [self.send, self.also]
    }
}

/// State event that opens a call.
pub const SLOT: Name = Name {
    send: "org.matrix.msc4143.rtc.slot",
    also: "m.rtc.slot",
};
/// Sticky event with a membership in the current format.
pub const MEMBER: Name = Name {
    send: "m.rtc.member",
    also: "org.matrix.msc4143.rtc.member",
};
/// State event with a membership in the pre-2026 format.
pub const STATE_MEMBER: &str = "org.matrix.msc3401.call.member";
/// How the media of a slot is encrypted: every member with a key of their own.
pub const PER_MEMBER: Name = Name {
    send: "org.matrix.msc4143.per_member",
    also: "m.per_member",
};
/// To-device event with a media key, for members in the current format.
pub const KEY: &str = "m.rtc.encryption_key";
/// The same for members in the pre-2026 format.
pub const STATE_KEY: &str = "io.element.call.encryption_keys";
/// Somebody starts a call.
pub const NOTIFICATION: Name = Name {
    send: "org.matrix.msc4075.rtc.notification",
    also: "m.rtc.notification",
};
/// The name the proposal gives it by now.
pub const INVITE: &str = "m.rtc.invite";
pub const DECLINE: Name = Name {
    send: "org.matrix.msc4310.rtc.decline",
    also: "m.rtc.decline",
};
/// An emoji that shows for a moment.
pub const REACTION: &str = "io.element.call.reaction";

pub const STICKY_KEY: Name = Name {
    send: "msc4354_sticky_key",
    also: "sticky_key",
};
/// The type of a LiveKit transport. Memberships in the pre-2026 format must say `also`.
pub const LIVEKIT: Name = Name {
    send: "m.livekit",
    also: "livekit",
};

pub const APPLICATION: &str = "m.call";
/// The slot of the room's one call as Element Call writes it, and with it everybody else.
pub const ROOM_SLOT: &str = "m.call#ROOM";
/// The same slot in the words of MSC4196.
pub const ROOM_SLOT_MSC: &str = "m.call#room";
