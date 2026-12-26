use anyhow::{Context, Result, anyhow};
use diddy_i18n::t;
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::api::client::room::upgrade_room;
use matrix_sdk::ruma::api::client::state::send_state_event;
use matrix_sdk::ruma::events::{AnyStateEventContent, StateEventType};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{OwnedUserId, RoomId, RoomVersionId};
use matrix_sdk::{Client, Room};
use tracing::warn;

use crate::membership::CreatedRoom;
use crate::room_settings::founders;
use crate::service::{Core, CoreFuture, replace_in_spaces, wait_for_room};

/// From this version on the creators of a room are above every power level,
/// and an upgrade has to say who stays one.
const FIRST_CREATOR_VERSION: u32 = 12;

/// Whether the new room needs to be told who its creators are.
pub fn supports_creators(version: &str) -> bool {
    version
        .parse::<u32>()
        .is_ok_and(|number| number >= FIRST_CREATOR_VERSION)
}

/// The creators of the old room that stay creators of the new one: all but the
/// user, whom the server makes one anyway. Nobody before version 12.
pub fn additional_creators(version: &str, founders: &[String], own_user_id: &str) -> Vec<String> {
    if !supports_creators(version) {
        return Vec::new();
    }
    founders
        .iter()
        .filter(|founder| founder.as_str() != own_user_id)
        .cloned()
        .collect()
}

/// Names the spaces of `old` in the new room, which the server leaves out.
async fn copy_parents(client: &Client, old: &Room, new_id: &RoomId) -> Result<()> {
    let parents = old
        .get_state_events(StateEventType::SpaceParent)
        .await
        .map_err(crate::tasks::error)?;
    for event in parents {
        let RawAnySyncOrStrippedState::Sync(raw) = event else {
            continue;
        };
        let (Some(space), Some(content)) = (
            raw.get_field::<String>("state_key")?,
            raw.get_field::<Raw<AnyStateEventContent>>("content")?,
        ) else {
            continue;
        };
        // An empty one is a space the room is not in any more.
        if content.json().get() == "{}" {
            continue;
        }
        let request = send_state_event::v3::Request::new_raw(
            new_id.to_owned(),
            StateEventType::SpaceParent,
            space,
            content,
        );
        client.send(request).await.map_err(crate::tasks::error)?;
    }
    Ok(())
}

impl Core {
    /// Replaces the room by a new one of `version`, also in the spaces that list
    /// it. The user is in the new room; the others have to join it.
    pub fn upgrade_room(&self, room_id: String, version: String) -> CoreFuture<CreatedRoom> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let id = RoomId::parse(&room_id)?;
            let room = client.get_room(&id).context("unknown room")?;
            let new_version = RoomVersionId::try_from(version.as_str()).map_err(|_| {
                anyhow!(t!("{{version}} is not a room version.", version = version))
            })?;
            let creators = additional_creators(
                &version,
                &founders(&room).await,
                room.own_user_id().as_str(),
            );
            let mut request = upgrade_room::v3::Request::new(id.clone(), new_version);
            request.additional_creators = creators
                .iter()
                .map(|user| OwnedUserId::try_from(user.as_str()))
                .collect::<Result<_, _>>()?;
            let response = client
                .send(request)
                .await
                .map_err(crate::tasks::error)
                .context(t!("Could not upgrade the room"))?;
            // The new room exists from here on, so a failure is only reported.
            let new_id = response.replacement_room;
            if let Err(err) = copy_parents(&client, &room, &new_id).await {
                warn!("naming the spaces of the new room failed: {err:#}");
            }
            let space_error = replace_in_spaces(&client, &id, &new_id).await;
            wait_for_room(&client, &new_id, false).await;
            core.emit_room_state(&client).await;
            Ok(CreatedRoom {
                room_id: new_id.to_string(),
                space_error,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creators_matter_from_version_twelve() {
        assert!(!supports_creators("10"));
        assert!(!supports_creators("11"));
        assert!(supports_creators("12"));
        assert!(supports_creators("13"));
        assert!(!supports_creators("org.example.custom"));
    }

    #[test]
    fn the_creators_stay_but_not_the_user_twice() {
        let founders = vec!["@a:x.org".to_owned(), "@me:x.org".to_owned()];
        assert_eq!(
            additional_creators("12", &founders, "@me:x.org"),
            ["@a:x.org"]
        );
        assert_eq!(
            additional_creators("10", &founders, "@me:x.org"),
            [] as [String; 0]
        );
        assert!(additional_creators("12", &[], "@me:x.org").is_empty());
    }
}
