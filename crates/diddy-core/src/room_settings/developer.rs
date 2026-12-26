//! Raw room events for the opt-in developer tools.
use anyhow::{Context, Result, ensure};
use matrix_sdk::ruma::api::client::state::get_state_events;
use serde::Deserialize;
use serde_json::Value;

use super::joined_room;
use crate::service::{Core, CoreFuture};

#[derive(Deserialize)]
pub struct EditableState {
    #[serde(rename = "type")]
    pub event_type: String,
    pub state_key: String,
    pub content: Value,
}

fn validated_content(event_type: &str, json: &str) -> Result<Value> {
    ensure!(
        !event_type.is_empty()
            && event_type.len() <= 255
            && !event_type
                .chars()
                .any(|c| c.is_whitespace() || c.is_control()),
        diddy_i18n::t!("Enter an event type without whitespace, up to 255 bytes.")
    );
    let content: Value = serde_json::from_str(json)?;
    ensure!(
        content.is_object(),
        diddy_i18n::t!("Event content must be a JSON object.")
    );
    Ok(content)
}

impl Core {
    pub fn editable_room_state(&self, room_id: String) -> CoreFuture<Vec<EditableState>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let response = client
                .send(get_state_events::v3::Request::new(
                    room.room_id().to_owned(),
                ))
                .await
                .map_err(crate::tasks::error)?;
            let mut events = response
                .room_state
                .iter()
                .map(|raw| raw.deserialize_as_unchecked::<EditableState>())
                .collect::<Result<Vec<_>, _>>()
                .context(diddy_i18n::t!("Could not read the room state."))?;
            events.sort_unstable_by(|a, b| {
                (&a.event_type, &a.state_key).cmp(&(&b.event_type, &b.state_key))
            });
            Ok(events)
        })
    }

    /// An empty state key is meaningful. Only None sends a timeline event.
    pub fn send_custom_room_event(
        &self,
        room_id: String,
        event_type: String,
        key: Option<String>,
        json: String,
    ) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let event_type = event_type.trim();
            let content = validated_content(event_type, &json)?;
            let room = joined_room(&core.client().await?, &room_id)?;
            let id = match key {
                Some(key) => {
                    room.send_state_event_raw(event_type, &key, content)
                        .await
                        .map_err(crate::tasks::error)?
                        .event_id
                }
                None => {
                    room.send_raw(event_type, content)
                        .await
                        .map_err(crate::tasks::error)?
                        .response
                        .event_id
                }
            };
            Ok(id.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_object_content_and_valid_type_names() {
        for kind in ["", "a b", "a\nb", &"x".repeat(256)] {
            assert!(validated_content(kind, "{}").is_err());
        }
        for content in ["null", "true", "[]", "{"] {
            assert!(validated_content("org.example.test", content).is_err());
        }
        assert_eq!(
            validated_content("m.room.name", r#"{"name":"new"}"#).unwrap()["name"],
            "new"
        );
    }
}
