//! Plain-data types that cross between the host application and plugins.
//!
//! They mirror the WIT records in `wit/plugin.wit` but belong to this crate,
//! so the application never depends on generated bindings and a change of the
//! binding generator cannot reach it.

/// A message of a room the user has open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageEvent {
    pub room_id: String,
    pub event_id: Option<String>,
    pub sender: String,
    pub sender_name: String,
    /// "text", "notice" or "emote".
    pub kind: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub is_own: bool,
}

/// A slash command a plugin registered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub usage: String,
}

/// The user submitted `/name args`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInvocation {
    pub name: String,
    pub args: String,
    pub room_id: String,
}

/// A plugin's answer to a slash command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandReply {
    /// Send this text instead of the typed command.
    Send(String),
    /// Nothing to send; the plugin dealt with it.
    Handled,
    /// Tell the user why it did not work and keep the typed text.
    Failed(String),
}

/// One device in the call.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CallDevice {
    pub user_id: String,
    pub device_id: String,
}

/// The call the user is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallInfo {
    pub room_id: String,
    pub own_user_id: String,
    pub own_device_id: String,
    /// Everybody in the call, the own device included.
    pub devices: Vec<CallDevice>,
}

/// A to-device message from somebody in the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallMessage {
    pub event_type: String,
    pub sender: String,
    /// The event's `content` as JSON text.
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

/// What the video player of the call view is told to do.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerCommand {
    Load { video_id: String, start: f64 },
    Unload,
    Listen,
    Play,
    Pause,
    SeekTo(f64),
    SetRate(f64),
    SetVolume(u8),
    Mute,
    Unmute,
    SetQuality(String),
    ShowError(String),
    ClearError,
}

/// What the player says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerReport {
    Connected,
    /// A `postMessage` of the YouTube player.
    Message(String),
}

/// The user's own choices for the video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchPrefs {
    pub volume: u8,
    pub muted: bool,
    pub quality: Option<String>,
    pub sponsorblock: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchAction {
    Start(String),
    StopForEveryone,
    CloseForMe,
    Reopen,
}

/// What the call view shows about the video.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchView {
    pub video: Option<WatchVideo>,
    pub closed: bool,
    pub toast: Option<WatchToast>,
    pub error: Option<String>,
    pub quality: Option<String>,
}

impl WatchView {
    /// A video is on (not stopped).
    pub fn running(&self) -> bool {
        self.video.is_some()
    }

    /// The player should be on screen: a video is on and the user did not
    /// close it.
    pub fn visible(&self) -> bool {
        self.running() && !self.closed
    }

    /// A video is on but closed for the user.
    pub fn hidden(&self) -> bool {
        self.running() && self.closed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchVideo {
    pub session: String,
    pub video_id: String,
    pub changed_by: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchToast {
    pub id: u64,
    pub text: String,
}

/// Something that happened, for the plugins whose permissions cover it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginEvent {
    CallStarted(CallInfo),
    CallDevices(Vec<CallDevice>),
    CallEnded,
    CallMessage(CallMessage),
    Tick,
    HttpResponse {
        id: u64,
        result: Result<HttpResponse, String>,
    },
    Player(PlayerReport),
    WatchPrefs(WatchPrefs),
    WatchAction(WatchAction),
}

/// Something a plugin asked the application to do during a call. The runtime
/// only collects these; the application performs them, so the plugin crate
/// needs no Matrix client and every effect passes the same checks.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    SendMessage {
        room_id: String,
        body: String,
    },
    Notify {
        title: String,
        body: String,
    },
    /// A to-device message to devices of the call (checked to be in it).
    SendCallMessage {
        event_type: String,
        content: String,
        to: Vec<CallDevice>,
    },
    /// `tick` events every this many milliseconds during calls, or none.
    SetTicks(Option<u32>),
    /// An HTTPS GET of a URL on one of the plugin's hosts; answer with
    /// [`PluginEvent::HttpResponse`] and this id.
    HttpGet {
        id: u64,
        url: String,
    },
    Player(PlayerCommand),
    SetWatchView(WatchView),
}
