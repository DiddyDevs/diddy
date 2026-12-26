//! The account data editor of Settings > Developer Tools (#78): lists, reads
//! and writes the account's global account data and that of one room.
//!
//! Everything is read from the server, not from the local store, so the
//! editor shows what is there now and a value saved a moment ago is never
//! stale. The checks on what the user typed are pure functions below.

use std::collections::BTreeSet;

use anyhow::{Context, Result, anyhow};
use matrix_sdk::Client;
use matrix_sdk::ruma::api::client::config::get_room_account_data;
use matrix_sdk::ruma::api::client::filter::{
    Filter as EventFilter, FilterDefinition, RoomEventFilter, RoomFilter,
};
use matrix_sdk::ruma::api::client::sync::sync_events;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use serde_json::Value;

use crate::service::{Core, CoreFuture};

/// The longest event type the editor accepts, in bytes (the spec's limit
/// for identifiers).
const MAX_TYPE_LEN: usize = 255;

impl Core {
    /// Types of the account data events of the account, or of one room when
    /// `room_id` is set, sorted (#78).
    pub fn account_data_types(&self, room_id: Option<String>) -> CoreFuture<Vec<String>> {
        let core = self.clone();
        self.run(async move {
            let room_id = parse_room_id(room_id)?;
            let client = core.client().await?;
            list_types(&client, room_id.as_deref()).await
        })
    }

    /// The content of one account data event as indented JSON text, or
    /// `None` if the account has no such event (#78).
    pub fn account_data(
        &self,
        room_id: Option<String>,
        event_type: String,
    ) -> CoreFuture<Option<String>> {
        let core = self.clone();
        self.run(async move {
            let room_id = parse_room_id(room_id)?;
            let event_type = parse_event_type(&event_type)?;
            let client = core.client().await?;
            let json = match room_id {
                None => client
                    .account()
                    .fetch_account_data(event_type.as_str().into())
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!("Could not read the account data."))?
                    .map(|raw| raw.json().get().to_owned()),
                Some(room_id) => fetch_room_data(&client, room_id, &event_type).await?,
            };
            Ok(json.map(|json| pretty(&json)))
        })
    }

    /// Replaces the content of one account data event; `content` must be a
    /// JSON object (#78).
    pub fn set_account_data(
        &self,
        room_id: Option<String>,
        event_type: String,
        content: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = parse_room_id(room_id)?;
            let event_type = parse_event_type(&event_type)?;
            let content = parse_content(&content)?;
            let client = core.client().await?;
            match room_id {
                None => {
                    client
                        .account()
                        .set_account_data_raw(
                            event_type.as_str().into(),
                            Raw::from_json_string(content)?,
                        )
                        .await
                        .map_err(crate::tasks::error)
                        .context(diddy_i18n::t!("Could not save the account data."))?;
                }
                Some(room_id) => {
                    let room = client
                        .get_room(&room_id)
                        .context(diddy_i18n::t!("You are not in that room."))?;
                    room.set_account_data_raw(
                        event_type.as_str().into(),
                        Raw::from_json_string(content)?,
                    )
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!("Could not save the account data."))?;
                }
            }
            Ok(())
        })
    }
}

/// Matrix has no endpoint that lists account data, so this asks for a fresh
/// sync that leaves out everything else: no presence, no timeline, no state,
/// and only the one room (or no room at all). Without a `since` token the
/// server answers with every event of the account data at once. The answer
/// is not fed to the SDK, so the regular sync is not affected.
async fn list_types(client: &Client, room_id: Option<&RoomId>) -> Result<Vec<String>> {
    let mut filter = FilterDefinition::ignore_all();
    match room_id {
        None => filter.account_data = EventFilter::empty(),
        Some(room_id) => {
            let mut room = RoomFilter::ignore_all();
            room.rooms = Some(vec![room_id.to_owned()]);
            room.timeline = RoomEventFilter::ignore_all();
            room.state = RoomEventFilter::ignore_all();
            room.ephemeral = RoomEventFilter::ignore_all();
            filter.room = room;
        }
    }
    let mut request = sync_events::v3::Request::new();
    request.filter = Some(filter.into());
    let response = client
        .send(request)
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not list the account data."))?;
    let types: Vec<String> = match room_id {
        None => response
            .account_data
            .events
            .iter()
            .filter_map(|event| event.get_field::<String>("type").ok().flatten())
            .collect(),
        Some(room_id) => response
            .rooms
            .join
            .get(room_id)
            .map(|room| {
                room.account_data
                    .events
                    .iter()
                    .filter_map(|event| event.get_field::<String>("type").ok().flatten())
                    .collect()
            })
            .unwrap_or_default(),
    };
    Ok(sorted_types(types))
}

async fn fetch_room_data(
    client: &Client,
    room_id: OwnedRoomId,
    event_type: &str,
) -> Result<Option<String>> {
    let user_id = client.user_id().context("not logged in")?.to_owned();
    let request = get_room_account_data::v3::Request::new(user_id, room_id, event_type.into());
    match client.send(request).await {
        Ok(response) => Ok(Some(response.account_data.json().get().to_owned())),
        Err(err) if matches!(err.client_api_error_kind(), Some(ErrorKind::NotFound)) => Ok(None),
        Err(err) => {
            Err(crate::tasks::error(err)
                .context(diddy_i18n::t!("Could not read the account data.")))
        }
    }
}

fn parse_room_id(room_id: Option<String>) -> Result<Option<OwnedRoomId>> {
    room_id
        .map(|id| {
            RoomId::parse(id.trim())
                .map_err(|_| anyhow!(diddy_i18n::t!("That is not a valid room ID.")))
        })
        .transpose()
}

/// The event type as typed, without surrounding spaces, if the server can
/// take it.
pub fn parse_event_type(input: &str) -> Result<String> {
    let event_type = input.trim();
    if event_type.is_empty() {
        return Err(anyhow!(diddy_i18n::t!(
            "Enter an event type, such as m.push_rules."
        )));
    }
    if event_type.chars().any(char::is_whitespace) {
        return Err(anyhow!(diddy_i18n::t!(
            "An event type cannot contain spaces."
        )));
    }
    if event_type.len() > MAX_TYPE_LEN {
        return Err(anyhow!(diddy_i18n::t!(
            "An event type can be at most {{max}} bytes long.",
            max = MAX_TYPE_LEN
        )));
    }
    Ok(event_type.to_owned())
}

/// The content as compact JSON, checked before anything is sent: account
/// data is always a JSON object.
pub fn parse_content(input: &str) -> Result<String> {
    let value: Value = serde_json::from_str(input).map_err(|err| {
        anyhow!(diddy_i18n::t!(
            "The content is not valid JSON: {{error}}.",
            error = err
        ))
    })?;
    if !value.is_object() {
        return Err(anyhow!(diddy_i18n::t!(
            "The content must be a JSON object."
        )));
    }
    Ok(value.to_string())
}

/// JSON text indented for reading and editing; text that is not JSON is
/// returned as it is.
pub fn pretty(json: &str) -> String {
    serde_json::from_str::<Value>(json)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| json.to_owned())
}

/// Event types sorted, each once, without empty ones.
pub fn sorted_types(types: impl IntoIterator<Item = String>) -> Vec<String> {
    types
        .into_iter()
        .filter(|event_type| !event_type.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_types_are_trimmed_and_checked() {
        assert_eq!(parse_event_type("  m.direct ").unwrap(), "m.direct");
        assert_eq!(
            parse_event_type("   ").unwrap_err().to_string(),
            "Enter an event type, such as m.push_rules."
        );
        assert_eq!(
            parse_event_type("m.push rules").unwrap_err().to_string(),
            "An event type cannot contain spaces."
        );
        assert!(parse_event_type(&"a".repeat(MAX_TYPE_LEN)).is_ok());
        assert_eq!(
            parse_event_type(&"a".repeat(MAX_TYPE_LEN + 1))
                .unwrap_err()
                .to_string(),
            "An event type can be at most 255 bytes long."
        );
    }

    #[test]
    fn content_must_be_a_json_object() {
        assert_eq!(
            parse_content("{ \"a\": [1, 2],\n \"b\": null }").unwrap(),
            r#"{"a":[1,2],"b":null}"#
        );
        assert_eq!(parse_content("{}").unwrap(), "{}");
        assert!(
            parse_content("{\"a\": }")
                .unwrap_err()
                .to_string()
                .starts_with("The content is not valid JSON: ")
        );
        for not_object in ["[]", "1", "\"text\"", "null"] {
            assert_eq!(
                parse_content(not_object).unwrap_err().to_string(),
                "The content must be a JSON object."
            );
        }
    }

    #[test]
    fn pretty_indents_json_and_keeps_other_text() {
        assert_eq!(pretty(r#"{"a":1}"#), "{\n  \"a\": 1\n}");
        assert_eq!(pretty("not json"), "not json");
    }

    #[test]
    fn types_are_sorted_once_without_empty_ones() {
        let types = ["m.push_rules", "", "m.direct", "m.push_rules"].map(String::from);
        assert_eq!(sorted_types(types), ["m.direct", "m.push_rules"]);
    }

    #[test]
    fn room_ids_are_checked() {
        assert_eq!(parse_room_id(None).unwrap(), None);
        assert_eq!(
            parse_room_id(Some(" !r:hs.example ".into()))
                .unwrap()
                .unwrap()
                .as_str(),
            "!r:hs.example"
        );
        assert!(parse_room_id(Some("room".into())).is_err());
    }
}
