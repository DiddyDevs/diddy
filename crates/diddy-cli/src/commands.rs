//! What the commands do. Their names, permissions and descriptions are in [`crate::command`].

pub mod account;
pub mod desktop;
pub mod event;
pub mod inbox;
pub mod message;
pub mod people;
pub mod poll;
pub mod room;
pub mod schedule;
pub mod thread;

use schemars::JsonSchema;
use serde::Deserialize;

/// The input of a command that takes none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Nothing {}

/// The input of a command about a whole room.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OneRoom {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
}

/// The input of a command about one message.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OneMessage {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The ID of the message
    pub message: String,
}

/// For fields that are on unless switched off.
fn yes() -> bool {
    true
}
