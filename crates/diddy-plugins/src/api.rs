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

/// Something a plugin asked the application to do during a call. The runtime
/// only collects these; the application performs them, so the plugin crate
/// needs no Matrix client and every effect passes the same checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    SendMessage { room_id: String, body: String },
    Notify { title: String, body: String },
}
