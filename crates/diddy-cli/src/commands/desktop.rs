//! What takes the desktop app: showing rooms, calls, streams and the soundboard. It is done there
//! (`diddy_ui::automation`), with what the buttons of the app do.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Nothing;
use crate::command::Context;
use crate::failure::Outcome;

/// Passes `input` on to the app, with the ID of its room.
async fn on_desktop(context: Context, command: &'static str, input: impl Serialize) -> Outcome {
    let mut input = serde_json::to_value(input).unwrap_or_default();
    if let Some(room) = input.get("room").and_then(Value::as_str) {
        let (core, id) = context.room(room).await?;
        input["room"] = json!(id);
        input["account"] = json!(core.account_id());
    }
    context.engine.owner.on_desktop(command, input).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Open {
    /// The room to show: its ID, address or exact name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// The ID of a message in that room to show
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

pub async fn open(context: Context, input: Open) -> Outcome {
    on_desktop(context, "open", input).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// A page, such as `notifications` or `calls`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

pub async fn settings(context: Context, input: Settings) -> Outcome {
    on_desktop(context, "settings", input).await
}

pub async fn call_state(context: Context, input: Nothing) -> Outcome {
    let _ = input;
    if !context.engine.owner.is_desktop() {
        return Ok(json!({ "in_call": false }));
    }
    on_desktop(context, "call_state", json!({})).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Join {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// Switch the microphone on
    #[serde(default)]
    pub microphone: bool,
    /// Switch the camera on
    #[serde(default)]
    pub camera: bool,
}

pub async fn join(context: Context, input: Join) -> Outcome {
    on_desktop(context, "join", input).await
}

pub async fn leave(context: Context, _: Nothing) -> Outcome {
    on_desktop(context, "leave", json!({})).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Decline {
    /// The room that rings
    pub room: String,
}

pub async fn decline(context: Context, input: Decline) -> Outcome {
    on_desktop(context, "decline", input).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    /// `true` switches it on, `false` off
    pub on: bool,
}

pub async fn microphone(context: Context, input: Switch) -> Outcome {
    on_desktop(context, "microphone", input).await
}

pub async fn sound(context: Context, input: Switch) -> Outcome {
    on_desktop(context, "sound", input).await
}

pub async fn camera(context: Context, input: Switch) -> Outcome {
    on_desktop(context, "camera", input).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hand {
    /// `true` raises it, `false` lowers it
    pub raised: bool,
}

pub async fn hand(context: Context, input: Hand) -> Outcome {
    on_desktop(context, "hand", input).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct React {
    /// The emoji
    pub emoji: String,
}

pub async fn react(context: Context, input: React) -> Outcome {
    on_desktop(context, "react", input).await
}

pub async fn sources(context: Context, _: Nothing) -> Outcome {
    on_desktop(context, "sources", json!({})).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartStream {
    /// The room whose call to stream to; without one, the call the computer is in
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// What to stream: an ID from `stream sources`, or a part of the title of exactly one window. Without it the main screen
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Switch the microphone on when joining the call
    #[serde(default)]
    pub microphone: bool,
}

pub async fn start_stream(context: Context, input: StartStream) -> Outcome {
    on_desktop(context, "start_stream", input).await
}

pub async fn stop_stream(context: Context, _: Nothing) -> Outcome {
    on_desktop(context, "stop_stream", json!({})).await
}

pub async fn sounds(context: Context, _: Nothing) -> Outcome {
    on_desktop(context, "sounds", json!({})).await
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Play {
    /// The name or ID of the sound
    pub sound: String,
}

pub async fn play(context: Context, input: Play) -> Outcome {
    on_desktop(context, "play", input).await
}
