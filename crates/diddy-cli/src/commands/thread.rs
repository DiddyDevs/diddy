//! Threads. One of them is read with `message.list`.

use diddy_core::automation::ThreadPage;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::command::Context;
use crate::failure::Outcome;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// How many threads: 1 to 50 (default 20)
    pub limit: Option<usize>,
    /// `next` of the page before
    pub before: Option<String>,
}

pub async fn list(context: Context, input: List) -> Outcome<ThreadPage> {
    let (core, room) = context.room(&input.room).await?;
    let limit = input.limit.unwrap_or(20);
    Ok(core.thread_posts(room, input.before, limit).await?)
}
