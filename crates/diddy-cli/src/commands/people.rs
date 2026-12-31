//! Other people: finding and removing them.

use diddy_core::moderation::ModerationAction;
use diddy_core::slash_commands::Targets;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::command::Context;
use crate::failure::{Code, Failure, Outcome};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    /// A part of the name or the Matrix ID
    pub text: String,
}

pub async fn search(context: Context, input: Search) -> Outcome {
    let core = context.core().await?;
    let found = core.search_users(input.text).await?;
    let people: Vec<_> = found
        .iter()
        .map(|person| json!({ "user_id": person.user_id, "name": person.name() }))
        .collect();
    Ok(people.into())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    /// The room: its ID, address or exact name
    pub room: String,
    /// The Matrix IDs of the people
    pub users: Vec<String>,
    /// Why, for everybody in the room to read
    pub reason: Option<String>,
}

pub async fn kick(context: Context, input: Remove) -> Outcome {
    let kick = ModerationAction::Kick;
    moderate(context, kick, input.room, input.users, input.reason).await
}

pub async fn ban(context: Context, input: Remove) -> Outcome {
    let ban = ModerationAction::Ban;
    moderate(context, ban, input.room, input.users, input.reason).await
}

pub async fn unban(context: Context, input: Remove) -> Outcome {
    let unban = ModerationAction::Unban;
    moderate(context, unban, input.room, input.users, input.reason).await
}

pub(super) async fn moderate(
    context: Context,
    action: ModerationAction,
    room: String,
    users: Vec<String>,
    reason: Option<String>,
) -> Outcome {
    if users.is_empty() {
        return Err(Failure::invalid("Whom? Give the Matrix IDs."));
    }
    let (core, room) = context.room(&room).await?;
    let targets = Targets {
        users,
        servers: Vec::new(),
    };
    let report = core.moderate_users(room, action, targets, reason).await?;
    let failed: Vec<_> = report
        .failed
        .iter()
        .map(|(user, why)| json!({ "user_id": user, "reason": why }))
        .collect();
    // Nothing worked: that is a failure, not a result.
    if report.done.is_empty() {
        let why: Vec<_> = report
            .failed
            .iter()
            .map(|(u, why)| format!("{u}: {why}"))
            .collect();
        return Err(Failure::new(Code::Failed, why.join(" ")));
    }
    Ok(json!({ "done": report.done, "failed": failed }))
}
