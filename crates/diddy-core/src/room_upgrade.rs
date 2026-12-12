//! Upgrading a room or space to another room version: the server makes a new
//! room, links the old one to it with a tombstone and moves the settings.
//! The previous client's "Upgrade Room" and "Upgrade Space"
//! (`features/room-settings/NativeRoomAddresses.tsx`).

use anyhow::{Context, Result, anyhow};
use matrix_sdk::ruma::api::client::room::upgrade_room;
use matrix_sdk::ruma::{OwnedUserId, RoomId, RoomVersionId};

use crate::room_settings::founders;
use crate::service::{Core, CoreFuture};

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

impl Core {
    /// Replaces the room by a new one of `version` and returns the new room's
    /// ID. The user is in the new room; the others have to join it.
    pub fn upgrade_room(&self, room_id: String, version: String) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let id = RoomId::parse(&room_id)?;
            let room = client.get_room(&id).context("unknown room")?;
            let new_version = RoomVersionId::try_from(version.as_str())
                .map_err(|_| anyhow!("{version} is not a room version."))?;
            let creators = additional_creators(
                &version,
                &founders(&room).await,
                room.own_user_id().as_str(),
            );
            let mut request = upgrade_room::v3::Request::new(id, new_version);
            request.additional_creators = creators
                .iter()
                .map(|user| OwnedUserId::try_from(user.as_str()))
                .collect::<Result<_, _>>()?;
            let response = client
                .send(request)
                .await
                .context("Could not upgrade the room")?;
            Ok(response.replacement_room.to_string())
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
