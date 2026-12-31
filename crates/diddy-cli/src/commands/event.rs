//! Waiting for what happens.

use std::time::Duration;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use tokio::time::Instant;

use crate::command::Context;
use crate::events::{EventKind, Filter};
use crate::failure::Outcome;

/// The longest wait. Whoever wants to wait longer asks again, with the cursor.
const MAX_WAIT: u64 = 10 * 60;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Wait {
    /// Only this room: its ID, address or exact name
    pub room: Option<String>,
    /// Only messages that name the account, and everything in direct chats
    #[serde(default)]
    pub for_me: bool,
    /// Only what this person does (Matrix ID)
    pub from: Option<String>,
    /// Only these kinds; without any all of them
    #[serde(default)]
    pub kinds: Vec<EventKind>,
    /// Also what the account itself does, here or elsewhere
    #[serde(default)]
    pub include_own: bool,
    /// The `cursor` of the answer before, to go on from there. Without it only what happens from now on counts
    pub after: Option<String>,
    /// How many seconds to wait, at most 600 (default 60). Then the answer has no events
    pub timeout: Option<u64>,
    /// At most this many events at once (default 50)
    pub limit: Option<usize>,
}

pub async fn wait(context: Context, input: Wait) -> Outcome {
    let filter = Filter {
        room: input.room,
        for_me: input.for_me,
        from: input.from,
        kinds: input.kinds,
        include_own: input.include_own,
    };
    let engine = &context.engine;
    let filter = engine
        .with_room_id(filter, context.account.as_deref())
        .await?;
    let mut follower = engine.events.follow(filter, input.after.as_deref());
    let limit = input.limit.unwrap_or(50).clamp(1, 500);
    let wait = Duration::from_secs(input.timeout.unwrap_or(60).min(MAX_WAIT));
    let deadline = Instant::now() + wait;
    loop {
        let events = follower.take(limit);
        let over = !events.is_empty() || follower.lost();
        // Not listening any more is as good as a timeout: the cursor goes on from here.
        if over
            || tokio::time::timeout_at(deadline, follower.more())
                .await
                .is_err()
        {
            return Ok(json!({
                "events": events,
                "cursor": follower.cursor(),
                // Told once, also when there is no event to tell it with.
                "gap": follower.lost(),
            }));
        }
    }
}
