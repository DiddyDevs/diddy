use diddy_core::create_options::restricted_supported;
use diddy_core::{RoomAccess, RoomSummary};

use crate::icons::Icon;
use diddy_i18n::{t, t_mark};

/// What is being created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    ChatRoom,
    VoiceRoom,
    Space,
}

pub fn title(kind: Kind) -> &'static str {
    match kind {
        Kind::ChatRoom => t!("New Chat Room"),
        Kind::VoiceRoom => t!("New Voice Room"),
        Kind::Space => t!("New Space"),
    }
}

/// The access tiles, in order. "Restricted" needs a space to restrict to and
/// a room version that knows it.
pub fn access_choices(has_space: bool, version: &str) -> Vec<RoomAccess> {
    let mut choices = vec![RoomAccess::Private, RoomAccess::Public];
    if has_space && restricted_supported(version) {
        choices.insert(0, RoomAccess::Restricted);
    }
    choices
}

/// The access that counts: the picked one while it is offered, otherwise
/// the first tile that keeps strangers out.
pub fn access(picked: Option<RoomAccess>, choices: &[RoomAccess]) -> RoomAccess {
    picked
        .filter(|picked| choices.contains(picked))
        .unwrap_or_else(|| choices.first().copied().unwrap_or_default())
}

/// Title and explanation of an access tile.
pub fn access_text(access: RoomAccess) -> (&'static str, &'static str) {
    match access {
        RoomAccess::Restricted => (
            t_mark!("Restricted"),
            t_mark!("Only member of parent space can join."),
        ),
        RoomAccess::Private => (
            t_mark!("Private"),
            t_mark!("Only people with invite can join."),
        ),
        RoomAccess::Public => (
            t_mark!("Public"),
            t_mark!("Anyone with the address can join."),
        ),
    }
}

pub fn access_icon(kind: Kind, access: RoomAccess) -> Icon {
    match (kind, access) {
        (Kind::ChatRoom, RoomAccess::Restricted) => Icon::Hash,
        (Kind::ChatRoom, RoomAccess::Private) => Icon::HashLock,
        (Kind::ChatRoom, RoomAccess::Public) => Icon::HashGlobe,
        (Kind::VoiceRoom, RoomAccess::Public) => Icon::VolumeHighGlobe,
        (Kind::VoiceRoom, _) => Icon::VolumeHigh,
        (Kind::Space, RoomAccess::Restricted) => Icon::Space,
        (Kind::Space, RoomAccess::Private) => Icon::SpaceLock,
        (Kind::Space, RoomAccess::Public) => Icon::SpaceGlobe,
    }
}

/// An address as typed: spaces become dashes.
pub fn address_text(typed: &str) -> String {
    typed.trim().replace(' ', "-")
}

/// What is known about whether the typed address is free.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Address {
    /// Nothing typed, or the server could not say.
    #[default]
    Unknown,
    Checking,
    Free,
    Taken,
}

pub const ADDRESS_TAKEN: &str =
    t_mark!("This address is already taken. Please select a different one.");

/// Why the form cannot be sent, or `None`.
pub fn refusal(
    kind: Kind,
    name: &str,
    access: RoomAccess,
    address: Address,
) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some(if kind == Kind::Space {
            t!("Give the space a name.")
        } else {
            t!("Give the room a name.")
        })
    } else if access == RoomAccess::Public && address == Address::Taken {
        Some(diddy_i18n::text(ADDRESS_TAKEN))
    } else {
        None
    }
}

/// How many people the founder field suggests.
const SUGGESTIONS: usize = 4;

/// People the user has a direct chat with whose ID contains what is typed,
/// without those already picked.
pub fn founder_suggestions(rooms: &[RoomSummary], typed: &str, picked: &[String]) -> Vec<String> {
    let typed = typed.trim().trim_start_matches('@').to_lowercase();
    if typed.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<String> = rooms
        .iter()
        .filter_map(|room| room.dm_user_id.as_ref())
        .filter(|id| id.to_lowercase().contains(&typed) && !picked.contains(id))
        .cloned()
        .collect();
    found.sort();
    found.dedup();
    found.truncate(SUGGESTIONS);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_is_offered_inside_a_space_and_then_preselected() {
        let inside = access_choices(true, "11");
        assert_eq!(
            inside,
            [
                RoomAccess::Restricted,
                RoomAccess::Private,
                RoomAccess::Public
            ]
        );
        assert_eq!(access(None, &inside), RoomAccess::Restricted);
        let outside = access_choices(false, "11");
        assert_eq!(outside, [RoomAccess::Private, RoomAccess::Public]);
        assert_eq!(access(None, &outside), RoomAccess::Private);
        assert_eq!(access_choices(true, "7"), outside);
    }

    #[test]
    fn a_pick_that_is_no_longer_offered_does_not_count() {
        let outside = access_choices(false, "11");
        assert_eq!(
            access(Some(RoomAccess::Public), &outside),
            RoomAccess::Public
        );
        assert_eq!(
            access(Some(RoomAccess::Restricted), &outside),
            RoomAccess::Private
        );
    }

    #[test]
    fn titles_and_tiles_use_the_old_wording() {
        assert_eq!(title(Kind::VoiceRoom), "New Voice Room");
        assert_eq!(title(Kind::Space), "New Space");
        assert_eq!(
            access_text(RoomAccess::Restricted),
            ("Restricted", "Only member of parent space can join.")
        );
    }

    #[test]
    fn the_form_needs_a_name_and_a_free_address() {
        let public = RoomAccess::Public;
        assert_eq!(
            refusal(Kind::ChatRoom, "  ", public, Address::Free),
            Some("Give the room a name.")
        );
        assert_eq!(
            refusal(Kind::Space, "", public, Address::Free),
            Some("Give the space a name.")
        );
        assert_eq!(
            refusal(Kind::ChatRoom, "a", public, Address::Taken),
            Some(ADDRESS_TAKEN)
        );
        // The address of a private room is not used.
        assert_eq!(
            refusal(Kind::ChatRoom, "a", RoomAccess::Private, Address::Taken),
            None
        );
        assert_eq!(refusal(Kind::ChatRoom, "a", public, Address::Unknown), None);
        assert_eq!(address_text(" my room "), "my-room");
    }

    #[test]
    fn founders_are_suggested_from_direct_chats() {
        let dm = |id: &str| RoomSummary {
            dm_user_id: Some(id.into()),
            ..Default::default()
        };
        let rooms = [dm("@bob:a.org"), dm("@alice:a.org"), dm("@bob:a.org")];
        assert_eq!(founder_suggestions(&rooms, "@BO", &[]), ["@bob:a.org"]);
        assert_eq!(
            founder_suggestions(&rooms, "a.org", &["@bob:a.org".into()]),
            ["@alice:a.org"]
        );
        assert!(founder_suggestions(&rooms, " ", &[]).is_empty());
    }
}
