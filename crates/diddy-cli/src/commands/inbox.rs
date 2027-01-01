//! What the account was notified of: the Notifications page of the app.

use diddy_core::InboxNotification;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::command::Context;
use crate::failure::Outcome;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Only what names the account
    #[serde(default)]
    pub mentions: bool,
    /// Only what was not read yet. A page is filtered once it is loaded, so it may be empty and still have a `next`
    #[serde(default)]
    pub unread: bool,
    /// `next` of the page before
    pub from: Option<String>,
}

pub async fn list(context: Context, input: List) -> Outcome {
    let core = context.core().await?;
    let feed = core.notifications_feed(input.from, input.mentions).await?;
    let shown: Vec<_> = feed
        .notifications
        .iter()
        .filter(|notification| !input.unread || !notification.is_read)
        .map(entry)
        .collect();
    Ok(json!({ "notifications": shown, "next": feed.next_token }))
}

fn entry(notification: &InboxNotification) -> Value {
    let mut shown = json!({
        "event_id": notification.event_id,
        "room_id": notification.room_id,
        "room_name": notification.room_name,
        "sender_id": notification.sender_id,
        "sender_name": notification.sender_name,
        "timestamp_ms": notification.timestamp_ms,
        "text": notification.body.to_plain(),
        "mention": notification.is_highlight,
        "read": notification.is_read,
    });
    let warning = notification.trust.filter(|warning| warning.marks_message());
    if let Some(warning) = warning {
        shown["warning"] = json!(warning.reason.text());
    }
    shown
}
