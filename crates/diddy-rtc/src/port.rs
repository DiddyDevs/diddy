//! What goes in and out of a [`Session`](crate::session::Session).
//!
//! Whoever drives a session runs each [`Request`] as a task of its own and hands back its
//! [`Reply`] or [`Failure`]. Nothing waits for anything unless the session does: requests that may
//! overlap are given out together (#1000).

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use serde_json::Value;

use crate::media::StreamKind;
use crate::view::{CallEvent, KeyRefusal, Undecryptable};

/// The time: since the driver started, which never jumps, and by the wall clock, which events use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Now {
    pub running: Duration,
    pub wall_ms: u64,
}

/// How an event reached the room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Cleartext,
    /// With the device that encrypted it, where that is known.
    Encrypted {
        device_id: Option<String>,
    },
}

/// An event of the room, decrypted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomEvent {
    pub event_id: String,
    pub sender: String,
    pub event_type: String,
    /// `None` for message events, sticky ones among them.
    pub state_key: Option<String>,
    pub origin_server_ts: u64,
    pub content: Value,
    pub origin: Origin,
}

/// All that a room says about its call right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallRoom {
    pub encrypted: bool,
    /// Slots, memberships in room state and live sticky events, in any order.
    pub events: Vec<RoomEvent>,
    /// Who of the senders above is joined to the room. `None` if that is not known, which hides
    /// nobody.
    pub joined: Option<BTreeSet<String>>,
}

/// A device in the call, as an address for keys.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceAddress {
    pub user_id: String,
    pub device_id: String,
}

/// 32 bytes for our own media; whatever length others chose for theirs. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct MediaKey(pub Vec<u8>);

impl fmt::Debug for MediaKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Enough for a spec to tell states with different keys apart, too little to be a key.
        let check = self
            .0
            .iter()
            .fold(0_u8, |sum, byte| sum.rotate_left(1) ^ byte);
        write!(f, "MediaKey({} bytes, {check:02x})", self.0.len())
    }
}

/// A to-device event with a media key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyMessage {
    pub sender: String,
    /// The device that encrypted it, or why it must not be taken.
    pub from: Result<String, KeyRefusal>,
    /// Never put in a log: the key is in it.
    pub content: SecretContent,
}

/// The content of an event with a key in it. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretContent(pub Value);

impl fmt::Debug for SecretContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretContent")
    }
}

/// Where an event goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    State { state_key: String },
    Sticky { lasts: Duration },
    Message,
}

/// An event to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub event_type: String,
    pub place: Place,
    pub content: Value,
}

/// A media server, as a homeserver or a membership names it. At least one of the two addresses is
/// there.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Transport {
    /// Of the media server itself; tokens come from the homeserver.
    pub url: Option<String>,
    /// Of the service that gives out its tokens.
    pub service_url: Option<String>,
    /// Whose homeserver it belongs to, if not to that of whoever publishes there.
    pub server_name: Option<String>,
}

/// One way to get a token for a media server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenWay {
    /// From our homeserver (MSC4195), which asks the other one if the media server is not its own.
    Homeserver {
        url: String,
        server_name: Option<String>,
    },
    /// `POST {service}/get_token`
    Service { service: String },
    /// `POST {service}/sfu/get`, which knows neither slots nor members.
    OldService { service: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenRequest {
    pub way: TokenWay,
    pub slot_id: String,
    pub member_id: String,
}

/// A token for a media server. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Token {
    pub url: String,
    pub jwt: String,
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// Something to ask of a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Answered by [`Reply::Sent`].
    Send(Outgoing),
    /// Has the homeserver send the event after a while. Answered by [`Reply::Scheduled`].
    Schedule {
        event: Outgoing,
        after: Duration,
    },
    /// Starts the while over. This and the next two are answered by [`Reply::Done`].
    Restart {
        delay_id: String,
    },
    SendNow {
        delay_id: String,
    },
    Cancel {
        delay_id: String,
    },
    /// Answered by [`Reply::Done`].
    Redact {
        event_id: String,
    },
    /// Encrypted for each of these devices. Answered by [`Reply::Delivered`].
    SendKey {
        event_type: &'static str,
        content: SecretContent,
        to: Vec<DeviceAddress>,
    },
    /// Answered by [`Reply::Token`].
    Token(TokenRequest),
    /// The media servers of our own homeserver. Answered by [`Reply::Transports`].
    Transports,
    /// The raised hands that relate to this event. Answered by [`Reply::Events`].
    Hands {
        event_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Sent {
        event_id: String,
    },
    Scheduled {
        delay_id: String,
    },
    Done,
    /// With those who did not get it.
    Delivered {
        failed: Vec<DeviceAddress>,
    },
    Token(Token),
    /// In the homeserver's order of preference; empty if it has none.
    Transports(Vec<Transport>),
    Events(Vec<RoomEvent>),
}

/// Why a request came to nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The server does not know such requests, or they are switched off.
    Unsupported,
    /// What it is about is no longer there: the delayed event was sent or cancelled.
    Gone,
    /// The delay is longer than the server allows.
    TooLong {
        most: Option<Duration>,
    },
    Forbidden(String),
    /// Ask again after this long.
    Limited(Option<Duration>),
    /// The server was not reached or had a problem of its own.
    Unreachable(String),
    /// It understood and said no.
    Refused(String),
}

/// In English, for the log and the details of an error.
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("the server does not support this"),
            Self::Gone => f.write_str("it is no longer there"),
            Self::TooLong { .. } => f.write_str("the server does not allow such a delay"),
            Self::Limited(_) => f.write_str("too many requests, try again later"),
            Self::Forbidden(why) | Self::Unreachable(why) | Self::Refused(why) => f.write_str(why),
        }
    }
}

/// Names a request until it is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestId(pub u64);

/// Names a connection to a media server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LinkId(pub u32);

/// What a connection to a media server reports. `identity` is that of a participant there.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    /// As whom, and whether we may publish. [`LinkEvent::Joined`] and [`LinkEvent::Stream`] follow
    /// for everybody who is there already.
    Connected {
        identity: String,
        can_publish: bool,
    },
    /// Interrupted; the client of the media server tries again by itself.
    Reconnecting,
    Reconnected,
    /// Never came up, or is gone for good. `refused`: by a server that was reached.
    Closed {
        refused: bool,
        why: String,
    },
    Joined {
        identity: String,
    },
    Left {
        identity: String,
    },
    /// A stream is there, or its state changed.
    Stream {
        identity: String,
        kind: StreamKind,
        muted: bool,
        encrypted: bool,
    },
    StreamGone {
        identity: String,
        kind: StreamKind,
    },
    /// Everybody who speaks there now, with how loud from 0 to 1.
    Speaking(Vec<(String, f32)>),
    Decrypting {
        identity: String,
        problem: Option<Undecryptable>,
    },
}

/// Names a wish that somebody waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WishId(pub u32);

/// Why a wish was not granted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Denied {
    /// The room does not have us in the call yet, or no longer.
    NotInCall,
    /// Our last reaction still shows.
    TooSoon,
    Failed(Failure),
}

/// What a person asks of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    RaiseHand(bool),
    React {
        emoji: String,
        name: String,
    },
    /// Our camera is on or off, which others may want to know.
    Camera(bool),
}

/// Something that happened.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// The room, once at the start and after every change.
    Room(CallRoom),
    /// A message event of the room that arrived: a decline, a hand, a reaction, or one of the
    /// events we sent coming back.
    Message(RoomEvent),
    /// The event is taken back.
    Redacted {
        event_id: String,
    },
    Key(KeyMessage),
    Answer(RequestId, Result<Reply, Failure>),
    Link(LinkId, LinkEvent),
    /// Answered by [`Output::Granted`] or [`Output::Denied`].
    Wish(WishId, Wish),
    Leave,
    /// Time has passed: [`Session::wake_at`](crate::session::Session::wake_at) is reached.
    Time,
}

/// Something to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Ask(RequestId, Request),
    /// Connect to a media server, and with `encrypted` never send or play anything that is not.
    Connect {
        link: LinkId,
        token: Token,
        encrypted: bool,
    },
    Disconnect {
        link: LinkId,
    },
    /// What this participant sends is encrypted with `key` where it says `index`.
    /// Holds for all connections, those to come as well.
    SetKey {
        identity: String,
        index: u8,
        key: MediaKey,
    },
    /// Encrypt what we send with our key `index` from now on. It was set before.
    UseKey {
        identity: String,
        index: u8,
    },
    /// Our streams go to this server, now that it is connected and others had time to get our
    /// key. Given again if the server changes.
    PublishOn {
        link: LinkId,
    },
    Granted(WishId),
    Denied(WishId, Denied),
    Tell(CallEvent),
}
