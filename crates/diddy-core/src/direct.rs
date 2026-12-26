//! `m.direct`: which rooms are direct chats with whom. The rules behind
//! `/converttodm` and `/converttoroom`; the account data is read and written
//! in `service/slash.rs`.

use std::collections::BTreeMap;

use anyhow::Result;
use matrix_sdk::ruma::api::error::ErrorKind;
use serde_json::Value;

pub(crate) const DIRECT_EVENT: &str = "m.direct";

/// The content of `m.direct`: a person and the rooms that are direct chats
/// with them.
pub type DirectMap = BTreeMap<String, Vec<String>>;

/// The list in the account data, empty if there is none yet.
pub(crate) fn from_content(content: &Value) -> Result<DirectMap> {
    if content.is_null() {
        return Ok(DirectMap::new());
    }
    Ok(serde::Deserialize::deserialize(content)?)
}

/// The map with `room_id` as the direct chat with `user_id`, and with nobody
/// else: a room is a direct chat with one person only.
pub fn mark_direct(map: &DirectMap, room_id: &str, user_id: &str) -> DirectMap {
    let mut marked = unmark_direct(map, room_id);
    marked
        .entry(user_id.to_owned())
        .or_default()
        .push(room_id.to_owned());
    marked
}

/// The map without `room_id`. People left with no direct chat are dropped.
pub fn unmark_direct(map: &DirectMap, room_id: &str) -> DirectMap {
    map.iter()
        .filter_map(|(user, rooms)| {
            let rooms: Vec<String> = rooms
                .iter()
                .filter(|room| room.as_str() != room_id)
                .cloned()
                .collect();
            (!rooms.is_empty()).then(|| (user.clone(), rooms))
        })
        .collect()
}

/// Whether a joined room counts as a direct chat: `m.direct` lists it and
/// at most two people are in it, joined or invited, the rule Element X uses.
/// Some clients leave group rooms in `m.direct` (a direct chat that got more
/// people, a room joined from an invite marked direct); those stay rooms.
/// While the member counts are not known yet (0), the listing decides.
pub fn is_direct_chat(listed_in_m_direct: bool, active_members: u64) -> bool {
    listed_in_m_direct && active_members <= 2
}

/// What is known about a member of the room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberFacts {
    pub user_id: String,
    pub joined: bool,
    /// When their membership last changed, in milliseconds.
    pub since: Option<u64>,
}

/// The person a room is most likely a direct chat with: the longest-joined
/// member other than `own`, or failing that anybody else who was ever there.
pub fn guess_partner(members: &[MemberFacts], own: &str) -> Option<String> {
    let oldest = |joined_only: bool| {
        members
            .iter()
            .filter(|member| member.user_id != own && (member.joined || !joined_only))
            .min_by_key(|member| member.since.unwrap_or(u64::MAX))
            .map(|member| member.user_id.clone())
    };
    oldest(true).or_else(|| oldest(false))
}

pub fn dm_invitees(users: &[String], own: &str) -> Vec<String> {
    let mut invitees: Vec<String> = Vec::new();
    for user in users {
        if user != own && !invitees.contains(user) {
            invitees.push(user.clone());
        }
    }
    invitees
}

/// Why a new direct chat with `user_id` is not created, given the Matrix
/// error code of looking up their profile (`None` when the lookup worked or
/// failed without one). Only `M_NOT_FOUND` says the user does not exist: a
/// server that hides profiles (`M_FORBIDDEN`) or cannot reach the other
/// server must not stop the chat.
pub fn unknown_user_error(lookup_error: Option<&ErrorKind>, user_id: &str) -> Option<String> {
    match lookup_error {
        Some(ErrorKind::NotFound) => Some(diddy_i18n::t!(
            "User not found: {{user}}. Check the ID and try again.",
            user = user_id
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_user_error_only_for_not_found() {
        assert_eq!(
            unknown_user_error(Some(&ErrorKind::NotFound), "@nobody:localhost").as_deref(),
            Some("User not found: @nobody:localhost. Check the ID and try again.")
        );
        assert_eq!(unknown_user_error(None, "@alice:example.org"), None);
        assert_eq!(
            unknown_user_error(Some(&ErrorKind::Forbidden), "@alice:example.org"),
            None
        );
        assert_eq!(
            unknown_user_error(Some(&ErrorKind::Unrecognized), "@alice:example.org"),
            None
        );
    }

    #[test]
    fn only_rooms_for_two_listed_in_m_direct_are_direct_chats() {
        // Two people joined, or one and the other invited.
        assert!(is_direct_chat(true, 2));
        // The partner left: still the direct chat with them.
        assert!(is_direct_chat(true, 1));
        // Counts not known yet: the listing decides.
        assert!(is_direct_chat(true, 0));
        // A group room that some client left in `m.direct`.
        assert!(!is_direct_chat(true, 3));
        assert!(!is_direct_chat(true, 40));
        // Not listed: a room, however small.
        assert!(!is_direct_chat(false, 2));
        assert!(!is_direct_chat(false, 0));
    }

    #[test]
    fn dm_invitees_drop_the_user_and_repeats() {
        let users: Vec<String> = ["@b:x.org", "@me:x.org", "@a:x.org", "@b:x.org"]
            .iter()
            .map(|user| (*user).to_owned())
            .collect();
        assert_eq!(dm_invitees(&users, "@me:x.org"), ["@b:x.org", "@a:x.org"]);
        assert!(dm_invitees(&["@me:x.org".to_owned()], "@me:x.org").is_empty());
    }

    fn map(entries: &[(&str, &[&str])]) -> DirectMap {
        entries
            .iter()
            .map(|(user, rooms)| {
                (
                    (*user).to_owned(),
                    rooms.iter().map(|room| (*room).to_owned()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn a_room_is_direct_with_one_person_only() {
        let before = map(&[("@a:x", &["!r", "!s"]), ("@b:x", &["!t"])]);
        let after = mark_direct(&before, "!r", "@b:x");
        assert_eq!(after, map(&[("@a:x", &["!s"]), ("@b:x", &["!t", "!r"])]));
        // Marking twice changes nothing more.
        assert_eq!(mark_direct(&after, "!r", "@b:x"), after);
    }

    #[test]
    fn unmarking_drops_people_without_chats() {
        let before = map(&[("@a:x", &["!r"]), ("@b:x", &["!t", "!r"])]);
        assert_eq!(unmark_direct(&before, "!r"), map(&[("@b:x", &["!t"])]));
        assert_eq!(unmark_direct(&before, "!none"), before);
    }

    fn member(user: &str, joined: bool, since: Option<u64>) -> MemberFacts {
        MemberFacts {
            user_id: user.into(),
            joined,
            since,
        }
    }

    #[test]
    fn the_partner_is_the_longest_joined_other_member() {
        let members = [
            member("@me:x", true, Some(1)),
            member("@new:x", true, Some(30)),
            member("@old:x", true, Some(20)),
            member("@left:x", false, Some(5)),
        ];
        assert_eq!(guess_partner(&members, "@me:x").as_deref(), Some("@old:x"));
    }

    #[test]
    fn without_joined_others_anybody_else_will_do() {
        let members = [
            member("@me:x", true, Some(1)),
            member("@left:x", false, Some(5)),
        ];
        assert_eq!(guess_partner(&members, "@me:x").as_deref(), Some("@left:x"));
        assert_eq!(guess_partner(&members[..1], "@me:x"), None);
    }
}
