//! What the composer of a room may do: write at all, or has the room been
//! replaced by an upgrade. The previous client puts a bar in place of the
//! composer in both cases (`features/room/RoomTombstone.tsx` and
//! `RoomView.tsx`).

use anyhow::Context as _;
use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::MessageLikeEventType;

use crate::service::{Core, CoreFuture};

/// Shown when the tombstone event brings no message of its own.
pub const REPLACED_MESSAGE: &str = "This room has been replaced and is no longer active.";
/// Shown in place of the composer for someone who may not write.
pub const NO_PERMISSION_MESSAGE: &str = "You do not have permission to post in this room";
/// "Failed to join replacement room!"
pub const JOIN_FAILED_MESSAGE: &str = "Failed to join replacement room!";

/// The `m.room.tombstone` event of an upgraded room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tombstone {
    /// A message of the room's administrators.
    pub body: Option<String>,
    /// The room that took its place.
    pub replacement_room_id: Option<String>,
}

impl Tombstone {
    /// What the bar says: the message of the event, or the standard one.
    pub fn message(&self) -> &str {
        self.body
            .as_deref()
            .map(str::trim)
            .filter(|body| !body.is_empty())
            .unwrap_or(REPLACED_MESSAGE)
    }
}

/// What a room lets the signed-in user do in its composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerAccess {
    pub can_send_message: bool,
    pub tombstone: Option<Tombstone>,
}

/// What stands in place of the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerSlot {
    /// The normal composer: access is not known yet, or nothing is in the way.
    Composer,
    /// The room was replaced.
    Replaced(Tombstone),
    /// Not allowed to write.
    ReadOnly,
}

/// The tombstone wins over the permission: nobody writes in a replaced room.
pub fn composer_slot(access: Option<&ComposerAccess>) -> ComposerSlot {
    match access {
        None => ComposerSlot::Composer,
        Some(ComposerAccess {
            tombstone: Some(tombstone),
            ..
        }) => ComposerSlot::Replaced(tombstone.clone()),
        Some(ComposerAccess {
            can_send_message: false,
            ..
        }) => ComposerSlot::ReadOnly,
        Some(_) => ComposerSlot::Composer,
    }
}

/// Servers that can help to join the replacement room, the most likely first:
/// the ones named in the two room IDs (`!opaque:server`), without repeats.
pub fn via_servers(current_room_id: &str, replacement_room_id: &str) -> Vec<String> {
    let mut via: Vec<String> = Vec::new();
    for id in [replacement_room_id, current_room_id] {
        if let Some((_, server)) = id.split_once(':')
            && !server.is_empty()
            && !via.iter().any(|known| known == server)
        {
            via.push(server.to_owned());
        }
    }
    via
}

impl Core {
    /// Whether the composer of `room_id` may be used, and whether the room was
    /// replaced. Read from what the client knows; no request is made.
    pub fn composer_access(&self, room_id: String) -> CoreFuture<ComposerAccess> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            // Unknown power levels allow writing: the server has the say.
            let can_send_message = room
                .power_levels_or_default()
                .await
                .user_can_send_message(room.own_user_id(), MessageLikeEventType::RoomMessage);
            let tombstone = room.tombstone_content().map(|content| Tombstone {
                body: content.body.filter(|body| !body.trim().is_empty()),
                replacement_room_id: content.replacement_room.map(|id| id.to_string()),
            });
            Ok(ComposerAccess {
                can_send_message,
                tombstone,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(can_send: bool, tombstone: Option<Tombstone>) -> ComposerAccess {
        ComposerAccess {
            can_send_message: can_send,
            tombstone,
        }
    }

    fn tombstone(body: Option<&str>) -> Tombstone {
        Tombstone {
            body: body.map(str::to_owned),
            replacement_room_id: Some("!new:example.org".into()),
        }
    }

    #[test]
    fn the_composer_stays_until_something_is_known() {
        assert_eq!(composer_slot(None), ComposerSlot::Composer);
        assert_eq!(
            composer_slot(Some(&access(true, None))),
            ComposerSlot::Composer
        );
    }

    #[test]
    fn people_who_may_not_write_get_the_bar() {
        assert_eq!(
            composer_slot(Some(&access(false, None))),
            ComposerSlot::ReadOnly
        );
    }

    #[test]
    fn a_replaced_room_shows_the_tombstone_even_when_writing_is_allowed() {
        let old = tombstone(Some("Moved"));
        for can_send in [true, false] {
            assert_eq!(
                composer_slot(Some(&access(can_send, Some(old.clone())))),
                ComposerSlot::Replaced(old.clone())
            );
        }
    }

    #[test]
    fn the_bar_says_what_the_event_says_or_the_standard_message() {
        assert_eq!(
            tombstone(Some("We moved to a new room")).message(),
            "We moved to a new room"
        );
        assert_eq!(tombstone(None).message(), REPLACED_MESSAGE);
        assert_eq!(tombstone(Some("   ")).message(), REPLACED_MESSAGE);
        assert_eq!(
            REPLACED_MESSAGE,
            "This room has been replaced and is no longer active."
        );
        assert_eq!(
            NO_PERMISSION_MESSAGE,
            "You do not have permission to post in this room"
        );
    }

    #[test]
    fn the_servers_of_both_rooms_help_joining() {
        assert_eq!(
            via_servers("!old:one.org", "!new:two.org"),
            ["two.org", "one.org"]
        );
        assert_eq!(via_servers("!old:one.org", "!new:one.org"), ["one.org"]);
        // Room IDs of newer room versions name no server.
        assert_eq!(via_servers("!old:one.org", "!opaque"), ["one.org"]);
        assert!(via_servers("!opaque", "!other").is_empty());
    }
}
