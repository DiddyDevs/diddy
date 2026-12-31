//! Messages that go out later.

use std::time::{SystemTime, UNIX_EPOCH};

use diddy_core::{Outgoing, Route, ScheduleRequest};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::OneRoom;
use crate::command::Context;
use crate::failure::{Failure, Outcome};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Add {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// The text, in Markdown
    pub text: String,
    /// When: 2027-01-31T09:00:00+01:00
    pub at: Option<String>,
    /// Or in how many minutes
    pub in_minutes: Option<u64>,
}

fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| {
        u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
    })
}

fn send_at(at: Option<&str>, in_minutes: Option<u64>, now_ms: u64) -> Outcome<u64> {
    match (at, in_minutes) {
        (Some(at), None) => {
            let at: jiff::Timestamp = at
                .parse()
                .map_err(|err| Failure::invalid(format!("at: {err}. It needs a time zone.")))?;
            u64::try_from(at.as_millisecond()).map_err(|_| Failure::invalid("at: long gone"))
        }
        (None, Some(minutes)) => Ok(now_ms.saturating_add(minutes.saturating_mul(60_000))),
        _ => Err(Failure::invalid("Say when: either `at` or `in_minutes`.")),
    }
}

fn route(route: Route) -> Value {
    json!(match route {
        Route::Server => "homeserver",
        // Diddy has to run then.
        Route::Local => "this_computer",
    })
}

pub async fn add(context: Context, input: Add) -> Outcome {
    let send_at_ms = send_at(input.at.as_deref(), input.in_minutes, now_ms())?;
    let (core, room_id) = context.room(&input.room).await?;
    let outcome = core
        .schedule_message(ScheduleRequest {
            room_id,
            composer_text: input.text.clone(),
            message: Outgoing::from(input.text),
            reply: None,
            send_at_ms,
            prefer_local: false,
        })
        .await?;
    Ok(json!({
        "id": outcome.key,
        "send_at_ms": send_at_ms,
        "route": route(outcome.route),
    }))
}

pub async fn list(context: Context, input: OneRoom) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let rows = core.scheduled_messages(room).await?;
    let rows: Vec<_> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.key,
                "room_id": row.room_id,
                "send_at_ms": row.send_at_ms,
                "route": route(row.route),
                "text": if row.text.is_empty() { &row.preview } else { &row.text },
            })
        })
        .collect();
    Ok(rows.into())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cancel {
    /// The ID from `schedule add` or `schedule list`
    pub id: String,
}

pub async fn cancel(context: Context, input: Cancel) -> Outcome {
    context.core().await?.cancel_scheduled(input.id).await?;
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_is_said_in_one_of_two_ways() {
        assert_eq!(
            send_at(Some("1970-01-01T01:00:01+01:00"), None, 5),
            Ok(1000)
        );
        assert_eq!(send_at(None, Some(2), 5), Ok(120_005));
        for (at, minutes) in [
            (None, None),
            (Some("1970-01-01T01:00:01+01:00"), Some(2)),
            (Some("tomorrow"), None),
            // Whose nine o'clock?
            (Some("2027-01-31T09:00:00"), None),
        ] {
            assert!(send_at(at, minutes, 5).is_err(), "{at:?} {minutes:?}");
        }
    }
}
