//! Polls.

use diddy_core::polls::check_draft;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::OneMessage;
use crate::command::Context;
use crate::failure::{Failure, Outcome};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The question
    pub question: String,
    /// An answer; two to twenty of them
    #[serde(rename = "answer")]
    pub answers: Vec<String>,
    /// How many answers one person may choose (default 1)
    pub choices: Option<usize>,
    /// Show the votes only when the poll has ended
    #[serde(default)]
    pub hidden: bool,
}

pub async fn create(context: Context, input: Create) -> Outcome {
    let choices = input.choices.unwrap_or(1);
    let draft = check_draft(&input.question, &input.answers, !input.hidden, choices)
        .map_err(Failure::invalid)?;
    let (core, room) = context.room(&input.room).await?;
    let sent = core.send_poll_post(room, draft).await?;
    Ok(json!({ "event_id": sent }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Vote {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The ID of the poll
    pub message: String,
    /// The numbers of the chosen answers, the first one being 1; none takes the vote back
    #[serde(default)]
    pub answers: Vec<usize>,
}

pub async fn vote(context: Context, input: Vote) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let sent = core.vote_post(room, input.message, input.answers).await?;
    Ok(json!({ "event_id": sent }))
}

pub async fn end(context: Context, input: OneMessage) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    // The votes are counted in the room's timeline.
    core.prepare_room(room.clone()).await?;
    core.end_poll(room, None, input.message).await?;
    Ok(json!({}))
}
