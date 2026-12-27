//! One message loaded by its id, as the Saved page of the inbox lists it:
//! sender, time and a line of text. The saved list itself only holds where a
//! message is (see `saved_messages`).

use matrix_sdk::RoomState;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::{EventId, RoomId, UserId};
use serde_json::Value;

use crate::inbox::{PreviewText, event_text};
use crate::retention::event_expired;
use crate::service::{Core, CoreFuture};
use crate::trust::{self, TrustWarning};

/// What became of a message that was looked up by id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessagePreview {
    Found {
        sender_id: String,
        /// Display name in the room, else the user id.
        sender_name: String,
        /// Milliseconds since the epoch.
        timestamp_ms: u64,
        /// The words, or what stands for anything else ("Photo: cat.png").
        body: PreviewText,
        trust: Option<TrustWarning>,
    },
    /// Deleted, or the server will not show it any more.
    Gone,
    /// Older than the room's retention time.
    Expired,
    /// The user is not in the room (any more).
    NotJoined,
}

/// Whether the event, as JSON, was deleted.
fn is_redacted(event: &Value) -> bool {
    event
        .get("unsigned")
        .and_then(|unsigned| unsigned.get("redacted_because"))
        .is_some()
}

impl Core {
    /// Loads one message of a joined room, from the local cache if it is
    /// there, else from the server.
    pub fn message_preview(&self, room_id: String, event_id: String) -> CoreFuture<MessagePreview> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let (Ok(room_id), Ok(event_id)) = (RoomId::parse(&room_id), EventId::parse(&event_id))
            else {
                return Ok(MessagePreview::Gone);
            };
            let Some(room) = client
                .get_room(&room_id)
                .filter(|room| room.state() == RoomState::Joined)
            else {
                return Ok(MessagePreview::NotJoined);
            };
            core.prepare_retention(&room);
            let event = match room.load_or_fetch_event(&event_id, None).await {
                Ok(event) => event,
                Err(err)
                    if matches!(
                        err.client_api_error_kind(),
                        Some(ErrorKind::NotFound | ErrorKind::Forbidden)
                    ) =>
                {
                    return Ok(MessagePreview::Gone);
                }
                Err(err) => return Err(crate::tasks::error(err)),
            };
            let event = crate::encryption_service::with_backed_up_key(&room, event).await;
            let json: Value = event.raw().deserialize_as_unchecked()?;
            if is_redacted(&json) {
                return Ok(MessagePreview::Gone);
            }
            if event_expired(&json, core.retention_cutoff(&room).await) {
                return Ok(MessagePreview::Expired);
            }
            let sender_id = json
                .get("sender")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let sender_name = match UserId::parse(&sender_id) {
                Ok(user_id) => crate::room_state::member_display_name(&room, &user_id).await,
                Err(_) => None,
            }
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| sender_id.clone());
            let trust = trust::of_event(&room, &event).await;
            Ok(MessagePreview::Found {
                sender_name,
                sender_id,
                timestamp_ms: json
                    .get("origin_server_ts")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                body: event_text(&json, Some(room.own_user_id().as_str())),
                trust,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redactions_are_noticed() {
        assert!(is_redacted(&serde_json::json!({
            "unsigned": { "redacted_because": {} }
        })));
        assert!(!is_redacted(&serde_json::json!({ "unsigned": {} })));
        assert!(!is_redacted(&serde_json::json!({})));
    }
}
