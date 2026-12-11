//! Creating a space: the request the UI fills in, the rules that check it and
//! the `createRoom` request built from it. The command itself is in
//! `service/create_space.rs`.
//!
//! The previous client (Cinny's `CreateSpace.tsx` and `createRoom` in
//! `components/create-room/utils.ts`) creates a room with
//! `creation_content.type = "m.space"`, an explicit `m.room.join_rules`
//! and `events_default: 50`, so that only moderators can
//! post into the space room itself. Diddy does the same and additionally pins
//! the preset and the history visibility, so the result does not depend on
//! the server's defaults.

use matrix_sdk::ruma::api::client::room::create_room::RoomPowerLevelsContentOverride;
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request, RoomPreset};
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::room::history_visibility::{
    HistoryVisibility, RoomHistoryVisibilityEventContent,
};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{Int, RoomVersionId, assign};
use serde_json::json;

use crate::create_options::{CreateOptions, RoomAccess, creation_content, join_rules};
use crate::membership::alias_local_part;

/// What the Create Space dialog asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateSpaceRequest {
    pub name: String,
    pub topic: Option<String>,
    pub access: RoomAccess,
    /// Local part of the public address, if it should have one.
    pub address: Option<String>,
    /// The space to list the new one in, which restricted access names too.
    pub parent_id: Option<String>,
    pub options: CreateOptions,
}

/// The power level needed to post into the space room itself, as in the
/// previous client: moderators announce, members only read.
pub const SPACE_EVENTS_DEFAULT: u32 = 50;

/// A request that passed [`check_space_request`]: trimmed, with the alias
/// reduced to its local part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidSpace {
    pub name: String,
    pub topic: Option<String>,
    pub access: RoomAccess,
    /// Only for public spaces.
    pub alias: Option<String>,
}

/// Checks a request before anything goes to the server. The error is shown
/// to the user as it is.
///
/// A space without a name is refused: it would show up in the rail as a bare
/// room ID. Only a public space has an address; others ignore whatever is in
/// the field.
pub fn check_space_request(
    request: &CreateSpaceRequest,
    own_server: &str,
) -> Result<ValidSpace, String> {
    let name = request.name.trim();
    if name.is_empty() {
        return Err("Give the space a name.".into());
    }
    let topic = request
        .topic
        .as_deref()
        .map(str::trim)
        .filter(|topic| !topic.is_empty())
        .map(str::to_owned);
    // Like the previous client, spaces typed into the address become dashes
    // ("my space" -> "my-space").
    let typed = request.address.as_deref().unwrap_or_default().trim();
    let alias = if request.access == RoomAccess::Public && !typed.trim_start_matches('#').is_empty()
    {
        Some(alias_local_part(&typed.replace(' ', "-"), own_server)?)
    } else {
        None
    };
    Ok(ValidSpace {
        name: name.to_owned(),
        topic,
        access: request.access,
        alias,
    })
}

/// The `createRoom` request for a checked space.
pub(crate) fn create_space_request(
    space: &ValidSpace,
    parent_id: Option<&str>,
    options: &CreateOptions,
) -> anyhow::Result<Request> {
    let preset = if space.access == RoomAccess::Public {
        RoomPreset::PublicChat
    } else {
        RoomPreset::PrivateChat
    };
    let power_levels = assign!(RoomPowerLevelsContentOverride::new(), {
        events_default: Some(Int::from(SPACE_EVENTS_DEFAULT)),
    });
    let rules = join_rules(space.access, parent_id, options.knock);
    let initial_state = vec![
        Raw::new(&json!({ "type": "m.room.join_rules", "state_key": "", "content": rules }))?
            .cast_unchecked(),
        InitialStateEvent::with_empty_state_key(RoomHistoryVisibilityEventContent::new(
            HistoryVisibility::Shared,
        ))
        .to_raw_any(),
    ];
    let creation_content = creation_content(Some("m.space"), options)
        .map(|content| Raw::new(&content).map(Raw::cast_unchecked))
        .transpose()?;
    let room_version = options
        .version
        .as_deref()
        .map(RoomVersionId::try_from)
        .transpose()?;
    Ok(assign!(Request::new(), {
        name: Some(space.name.clone()),
        topic: space.topic.clone(),
        preset: Some(preset),
        room_alias_name: space.alias.clone(),
        creation_content: creation_content,
        power_level_content_override: Some(Raw::new(&power_levels)?),
        initial_state: initial_state,
        room_version: room_version,
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const SERVER: &str = "example.org";

    fn request(name: &str, access: RoomAccess, address: Option<&str>) -> CreateSpaceRequest {
        CreateSpaceRequest {
            name: name.into(),
            address: address.map(str::to_owned),
            access,
            ..CreateSpaceRequest::default()
        }
    }

    fn valid(access: RoomAccess, alias: Option<&str>) -> ValidSpace {
        ValidSpace {
            name: "Rustaceans".into(),
            topic: Some("All things Rust".into()),
            access,
            alias: alias.map(str::to_owned),
        }
    }

    fn built(space: &ValidSpace) -> Request {
        create_space_request(space, None, &CreateOptions::default()).unwrap()
    }

    fn json_of<T>(raw: &Raw<T>) -> Value {
        serde_json::from_str(raw.json().get()).unwrap()
    }

    /// `(type, content)` of every initial state event.
    fn initial_state(request: &Request) -> Vec<(String, Value)> {
        request
            .initial_state
            .iter()
            .map(|event| {
                let event = json_of(event);
                assert_eq!(event["state_key"], "");
                (
                    event["type"].as_str().unwrap().to_owned(),
                    event["content"].clone(),
                )
            })
            .collect()
    }

    #[test]
    fn an_empty_name_is_refused() {
        // The rail "+" once called `create_space(Default::default())`.
        for name in ["", "   ", "\n\t"] {
            assert_eq!(
                check_space_request(&request(name, RoomAccess::Private, None), SERVER),
                Err("Give the space a name.".into()),
                "{name:?}"
            );
        }
        assert_eq!(
            check_space_request(&CreateSpaceRequest::default(), SERVER),
            Err("Give the space a name.".into())
        );
    }

    #[test]
    fn private_spaces_are_trimmed_and_ignore_the_address() {
        let checked = check_space_request(
            &CreateSpaceRequest {
                name: "  Rustaceans ".into(),
                topic: Some("  ".into()),
                address: Some("leftover".into()),
                ..CreateSpaceRequest::default()
            },
            SERVER,
        );
        assert_eq!(
            checked,
            Ok(ValidSpace {
                name: "Rustaceans".into(),
                topic: None,
                access: RoomAccess::Private,
                alias: None,
            })
        );
        let with_topic = CreateSpaceRequest {
            topic: Some(" All things Rust ".into()),
            ..request("Rustaceans", RoomAccess::Private, None)
        };
        assert_eq!(
            check_space_request(&with_topic, SERVER).map(|space| space.topic),
            Ok(Some("All things Rust".into()))
        );
    }

    #[test]
    fn the_address_of_a_public_space_is_optional_but_has_to_be_ours() {
        let alias = |address: Option<&str>| {
            check_space_request(&request("Rustaceans", RoomAccess::Public, address), SERVER)
                .map(|space| space.alias)
        };
        assert_eq!(alias(Some("rust")), Ok(Some("rust".into())));
        assert_eq!(alias(Some(" #rust:example.org ")), Ok(Some("rust".into())));
        assert_eq!(alias(Some("rust lang")), Ok(Some("rust-lang".into())));
        for missing in [None, Some(""), Some("  "), Some("#")] {
            assert_eq!(alias(missing), Ok(None), "{missing:?}");
        }
        assert_eq!(
            alias(Some("#rust:other.org")),
            Err("The address has to be on example.org.".into())
        );
        assert_eq!(
            alias(Some("a#b")),
            Err("The address cannot contain spaces or #.".into())
        );
        assert_eq!(
            alias(Some(&"a".repeat(250))),
            Err("The address is too long.".into())
        );
    }

    #[test]
    fn a_private_space_is_invite_only() {
        let request = built(&valid(RoomAccess::Private, None));
        assert_eq!(request.name.as_deref(), Some("Rustaceans"));
        assert_eq!(request.topic.as_deref(), Some("All things Rust"));
        assert_eq!(request.preset, Some(RoomPreset::PrivateChat));
        assert_eq!(request.room_alias_name, None);
        assert_eq!(
            initial_state(&request),
            vec![
                ("m.room.join_rules".into(), json!({ "join_rule": "invite" })),
                (
                    "m.room.history_visibility".into(),
                    json!({ "history_visibility": "shared" })
                ),
            ]
        );
    }

    #[test]
    fn a_public_space_is_public_with_its_address() {
        let request = built(&valid(RoomAccess::Public, Some("rust")));
        assert_eq!(request.preset, Some(RoomPreset::PublicChat));
        assert_eq!(request.room_alias_name.as_deref(), Some("rust"));
        assert_eq!(
            initial_state(&request)[0],
            ("m.room.join_rules".into(), json!({ "join_rule": "public" }))
        );
        // Not published in the room directory, as in the previous client.
        assert_eq!(
            request.visibility,
            matrix_sdk::ruma::api::client::room::Visibility::Private
        );
    }

    #[test]
    fn every_space_is_typed_and_only_moderators_post() {
        for access in [RoomAccess::Private, RoomAccess::Public] {
            let request = built(&valid(access, None));
            assert_eq!(
                json_of(request.creation_content.as_ref().unwrap()),
                json!({ "type": "m.space" })
            );
            assert_eq!(
                json_of(request.power_level_content_override.as_ref().unwrap()),
                json!({ "events_default": SPACE_EVENTS_DEFAULT })
            );
        }
    }

    #[test]
    fn the_advanced_options_reach_the_request() {
        let options = CreateOptions {
            knock: true,
            federate: false,
            version: Some("12".into()),
            creators: vec!["@b:example.org".into()],
        };
        let space = valid(RoomAccess::Restricted, None);
        let request = create_space_request(&space, Some("!p:example.org"), &options).unwrap();
        assert_eq!(
            initial_state(&request)[0].1["join_rule"],
            "knock_restricted"
        );
        assert_eq!(request.room_version, Some(RoomVersionId::V12));
        assert_eq!(
            json_of(request.creation_content.as_ref().unwrap()),
            json!({
                "type": "m.space",
                "m.federate": false,
                "additional_creators": ["@b:example.org"],
            })
        );
    }
}
