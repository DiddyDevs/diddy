//! Other people: finding and removing them.

use diddy_core::moderation::{ModerationAction, ModerationReport};
use diddy_core::slash_commands::{Targets, parse_past};
use diddy_core::{Core, RedactReport};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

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

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ban {
    /// The room: its ID, address or exact name
    pub room: String,
    /// The Matrix IDs of the people
    pub users: Vec<String>,
    /// Why, for everybody in the room to read
    pub reason: Option<String>,
    /// Also delete their messages of this time, like 1h or 2d
    pub delete_past: Option<String>,
}

pub async fn ban(context: Context, input: Ban) -> Outcome {
    // Before anybody is banned: a ban with half of what was asked is no use.
    let past_ms = past_of(input.delete_past.as_deref())?;
    let ban = ModerationAction::Ban;
    let reason = input.reason.clone();
    let (core, room, report) =
        carry_out(context, ban, input.room, input.users, input.reason).await?;
    let banned = report.done.clone();
    let mut result = result_of(report)?;
    let Some(past_ms) = past_ms else {
        return Ok(result);
    };
    let targets = Targets {
        users: banned,
        servers: Vec::new(),
    };
    let deletion = core.redact_user_messages(room, targets, past_ms, Vec::new(), reason);
    tell_deletion(&mut result, deletion.await);
    Ok(result)
}

fn past_of(input: Option<&str>) -> Result<Option<u64>, Failure> {
    input
        .map(|input| {
            parse_past(input)
                .ok_or_else(|| Failure::invalid("`delete_past` takes a time like 30m, 1h or 2d."))
        })
        .transpose()
}

/// The ban worked, so a deletion that did not is part of the result rather
/// than the failure of the command.
fn tell_deletion(result: &mut Value, deletion: anyhow::Result<RedactReport>) {
    match deletion {
        Ok(report) => {
            result["deleted"] = report.deleted.into();
            result["not_deleted"] = report.failed.into();
            result["incomplete"] = report.incomplete.into();
        }
        Err(err) => result["delete_error"] = format!("{err:#}").into(),
    }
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
    let (_, _, report) = carry_out(context, action, room, users, reason).await?;
    result_of(report)
}

/// Does `action` to `users`; also says with which account and in which room.
async fn carry_out(
    context: Context,
    action: ModerationAction,
    room: String,
    users: Vec<String>,
    reason: Option<String>,
) -> Result<(Core, String, ModerationReport), Failure> {
    if users.is_empty() {
        return Err(Failure::invalid("Whom? Give the Matrix IDs."));
    }
    let (core, room) = context.room(&room).await?;
    let targets = Targets {
        users,
        servers: Vec::new(),
    };
    let report = core
        .moderate_users(room.clone(), action, targets, reason)
        .await?;
    Ok((core, room, report))
}

fn result_of(report: ModerationReport) -> Outcome {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_that_is_none_is_refused_before_the_ban() {
        assert_eq!(past_of(None).unwrap(), None);
        assert_eq!(past_of(Some("2h")).unwrap(), Some(7_200_000));
        for wrong in ["", "1w", "yesterday"] {
            assert_eq!(past_of(Some(wrong)).unwrap_err().code, Code::InvalidInput);
        }
    }

    #[test]
    fn a_failed_deletion_still_says_that_the_ban_worked() {
        let mut result = json!({ "done": ["@a:x.org"] });
        tell_deletion(&mut result, Err(anyhow::anyhow!("no history")));
        assert_eq!(
            result,
            json!({ "done": ["@a:x.org"], "delete_error": "no history" })
        );
        let report = RedactReport {
            deleted: 3,
            failed: 1,
            incomplete: false,
        };
        let mut result = json!({});
        tell_deletion(&mut result, Ok(report));
        assert_eq!(
            result,
            json!({ "deleted": 3, "not_deleted": 1, "incomplete": false })
        );
    }
}
