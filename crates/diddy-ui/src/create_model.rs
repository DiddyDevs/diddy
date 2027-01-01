use std::collections::{HashMap, HashSet};

use diddy_core::create_options::restricted_supported;
use diddy_core::{MemberSummary, Membership, RoomAccess, RoomSummary, UserSuggestion};

use crate::icons::Icon;
use crate::name_search::folded;
use crate::rail::looks_like_user_id;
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

/// What the main button of the form says.
pub fn action(kind: Kind) -> &'static str {
    match kind {
        Kind::ChatRoom | Kind::VoiceRoom => t!("Create Room"),
        Kind::Space => t!("Create Space"),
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
            t_mark!("Only members of the surrounding space can join."),
        ),
        RoomAccess::Private => (t_mark!("Private"), t_mark!("You need an invite to join.")),
        RoomAccess::Public => (
            t_mark!("Public"),
            t_mark!("Anyone who knows the address can join."),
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
    t_mark!("This address is already taken. Please choose another one.");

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

/// How many people a picker lists at once.
pub const PEOPLE_SHOWN: usize = 5;

/// The people one has a direct chat with, most recently active first.
pub fn recent_people(rooms: &[RoomSummary]) -> Vec<UserSuggestion> {
    let mut direct: Vec<&RoomSummary> = rooms
        .iter()
        .filter(|room| room.is_direct && room.dm_user_id.is_some())
        .collect();
    direct.sort_by(|a, b| b.recency.cmp(&a.recency).then_with(|| a.id.cmp(&b.id)));
    let mut seen = HashSet::new();
    let mut people = Vec::new();
    for room in direct {
        if let Some(user_id) = room.dm_user_id.as_deref()
            && seen.insert(user_id)
        {
            people.push(UserSuggestion {
                user_id: user_id.to_owned(),
                display_name: room
                    .dm_display_name
                    .clone()
                    .or_else(|| Some(room.title().to_owned()).filter(|name| !name.is_empty())),
                avatar_url: room.dm_avatar_url.clone(),
            });
        }
    }
    people
}

/// The full Matrix ID that was typed, unless it is one's own.
pub fn typed_id(typed: &str, own: Option<&str>) -> Option<String> {
    let typed = typed.trim();
    (looks_like_user_id(typed) && own != Some(typed)).then(|| typed.to_owned())
}

/// What a picker lists under its field: the recent people while nothing is
/// typed; else the typed ID itself, the recent people that match and what the
/// user directory found. Nobody who is chosen already, and not oneself.
pub fn people_rows(
    recents: &[UserSuggestion],
    found: &[UserSuggestion],
    typed: &str,
    chosen: &[&str],
    own: Option<&str>,
) -> Vec<UserSuggestion> {
    let term = folded(typed.trim().trim_start_matches('@'));
    let listed = |person: &&UserSuggestion| {
        !chosen.contains(&person.user_id.as_str()) && own != Some(person.user_id.as_str())
    };
    let mut rows: Vec<UserSuggestion> = Vec::new();
    let push = |person: &UserSuggestion, rows: &mut Vec<UserSuggestion>| {
        if listed(&person) && rows.iter().all(|row| row.user_id != person.user_id) {
            rows.push(person.clone());
        }
    };
    if let Some(user_id) = typed_id(typed, own) {
        let known = recents
            .iter()
            .chain(found)
            .find(|person| person.user_id == user_id);
        let typed = known.cloned().unwrap_or(UserSuggestion {
            user_id,
            display_name: None,
            avatar_url: None,
        });
        push(&typed, &mut rows);
    }
    let matches = |person: &&UserSuggestion| {
        term.is_empty()
            || folded(person.name()).contains(&term)
            || folded(&person.user_id).contains(&term)
    };
    let directory: &[UserSuggestion] = if term.is_empty() { &[] } else { found };
    for person in recents.iter().filter(matches).chain(directory) {
        push(person, &mut rows);
        if rows.len() == PEOPLE_SHOWN {
            break;
        }
    }
    rows
}

/// Whom a dialog acts on: the chosen people, and the ID still in the field.
pub fn people_targets(chosen: &[&str], typed: &str, own: Option<&str>) -> Vec<String> {
    let mut targets: Vec<String> = chosen.iter().map(|id| (*id).to_owned()).collect();
    if let Some(typed) = typed_id(typed, own)
        && !targets.contains(&typed)
    {
        targets.push(typed);
    }
    targets
}

/// Who is in a room already, by user ID, and whether as a member or with an
/// invite that waits. An invite would change nothing for them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Present(HashMap<String, Membership>);

impl Present {
    /// The members of the room are known now. Who was invited meanwhile stays.
    pub fn loaded(&mut self, members: &[MemberSummary]) {
        for member in members {
            if matches!(member.membership, Membership::Joined | Membership::Invited) {
                self.0.insert(member.user_id.clone(), member.membership);
            }
        }
    }

    /// These got an invite just now.
    pub fn invited(&mut self, user_ids: &[String]) {
        for user_id in user_ids {
            self.0.insert(user_id.clone(), Membership::Invited);
        }
    }

    pub fn has(&self, user_id: &str) -> bool {
        self.0.contains_key(user_id)
    }

    /// What is `typed`, unless it is the ID of somebody who is there.
    pub fn unless_there<'a>(&self, typed: &'a str) -> &'a str {
        if self.has(typed.trim()) { "" } else { typed }
    }

    /// What the picker says about the person instead of offering them.
    pub fn note(&self, user_id: &str) -> Option<&'static str> {
        Some(match self.0.get(user_id)? {
            Membership::Joined => diddy_i18n::t!("Already a member"),
            _ => diddy_i18n::t!("Already invited"),
        })
    }

    /// Whom the picker leaves out: the `chosen`, and while nothing is `typed`
    /// everybody who is there. Whoever is looked for by name is listed, so that
    /// it can say why they need no invite.
    pub fn left_out<'a>(&'a self, typed: &str, chosen: &[&'a str]) -> Vec<&'a str> {
        let mut out = chosen.to_vec();
        if typed.trim().is_empty() {
            out.extend(self.0.keys().map(String::as_str));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_in_the_room_is_not_offered_but_explained() {
        let member = |user_id: &str, membership| MemberSummary {
            user_id: user_id.into(),
            display_name: None,
            avatar_url: None,
            power_level: 0,
            membership,
            since: None,
            bot: false,
            reason: None,
        };
        let mut present = Present::default();
        present.invited(&["@quick:x".into()]);
        present.loaded(&[
            member("@in:x", Membership::Joined),
            member("@waiting:x", Membership::Invited),
            member("@gone:x", Membership::Left),
            member("@asked:x", Membership::Knocked),
        ]);
        assert_eq!(present.note("@in:x"), Some("Already a member"));
        assert_eq!(present.note("@waiting:x"), Some("Already invited"));
        assert_eq!(present.note("@quick:x"), Some("Already invited"));
        assert!(!present.has("@gone:x") && !present.has("@asked:x"));

        let mut out = present.left_out(" ", &["@chosen:x"]);
        out.sort_unstable();
        assert_eq!(out, ["@chosen:x", "@in:x", "@quick:x", "@waiting:x"]);
        assert_eq!(present.left_out("in", &["@chosen:x"]), ["@chosen:x"]);

        // The ID in the field counts only where an invite does something.
        assert_eq!(present.unless_there(" @in:x "), "");
        assert_eq!(present.unless_there("@gone:x"), "@gone:x");
    }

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

    fn person(id: &str, name: Option<&str>) -> UserSuggestion {
        UserSuggestion {
            user_id: id.into(),
            display_name: name.map(Into::into),
            avatar_url: None,
        }
    }

    fn ids(people: &[UserSuggestion]) -> Vec<&str> {
        people
            .iter()
            .map(|person| person.user_id.as_str())
            .collect()
    }

    #[test]
    fn recent_people_are_the_direct_chats_newest_first() {
        let dm = |room: &str, user: &str, recency| RoomSummary {
            id: room.into(),
            is_direct: true,
            dm_user_id: Some(user.into()),
            recency,
            ..Default::default()
        };
        let group = RoomSummary {
            id: "!g".into(),
            ..Default::default()
        };
        let rooms = [
            dm("!1", "@old:a", Some(1)),
            dm("!2", "@new:a", Some(9)),
            group,
            dm("!3", "@never:a", None),
            dm("!4", "@new:a", Some(2)),
        ];
        assert_eq!(
            ids(&recent_people(&rooms)),
            ["@new:a", "@old:a", "@never:a"]
        );
    }

    #[test]
    fn the_first_room_in_recency_order_supplies_the_profile() {
        let dm = |id: &str, name: &str, recency| RoomSummary {
            id: id.into(),
            is_direct: true,
            dm_user_id: Some("@alice:a".into()),
            dm_display_name: Some(name.into()),
            dm_avatar_url: Some(format!("mxc://a/{name}")),
            recency: Some(recency),
            ..Default::default()
        };
        let rooms = [dm("!b", "B", 9), dm("!a", "A", 9), dm("!c", "C", 1)];
        let people = recent_people(&rooms);
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].name(), "A");
        assert_eq!(people[0].avatar_url.as_deref(), Some("mxc://a/A"));
    }

    #[test]
    fn only_distinct_eligible_matches_count_towards_the_limit() {
        let named = |id| person(id, Some("Éva"));
        let recents = ["@m:a", "@x:a", "@1:a", "@2:a", "@3:a", "@4:a"].map(named);
        let found = ["@4:a", "@5:a", "@6:a"].map(|id| person(id, None));
        let rows = people_rows(&recents, &found, "éVA", &["@x:a"], Some("@m:a"));
        assert_eq!(ids(&rows), ["@1:a", "@2:a", "@3:a", "@4:a", "@5:a"]);
    }

    #[test]
    fn a_picker_lists_recent_people_until_one_types() {
        let recents = [person("@bob:a", Some("Bob")), person("@eve:a", Some("Eve"))];
        let found = [person("@bobby:a", None), person("@bob:a", Some("Bob"))];
        let rows =
            |typed, chosen: &[&str]| people_rows(&recents, &found, typed, chosen, Some("@me:a"));
        assert_eq!(ids(&rows("", &[])), ["@bob:a", "@eve:a"]);
        assert_eq!(ids(&rows("@BOB", &[])), ["@bob:a", "@bobby:a"]);
        assert_eq!(ids(&rows("bob", &["@bob:a"])), ["@bobby:a"]);
        // A full ID nobody knows can be chosen as it is.
        assert_eq!(ids(&rows("@zed:b", &[]))[0], "@zed:b");
        assert!(rows("@me:a", &[]).iter().all(|p| p.user_id != "@me:a"));
    }

    #[test]
    fn a_picker_shows_only_a_handful() {
        let many: Vec<_> = (0..20).map(|n| person(&format!("@u{n}:a"), None)).collect();
        assert_eq!(people_rows(&many, &[], "", &[], None).len(), PEOPLE_SHOWN);
    }

    #[test]
    fn the_id_in_the_field_counts_too() {
        assert_eq!(people_targets(&["@a:x"], "@b:x", None), ["@a:x", "@b:x"]);
        assert_eq!(people_targets(&["@a:x"], "@a:x", None), ["@a:x"]);
        assert_eq!(people_targets(&[], "bob", None), Vec::<String>::new());
        assert_eq!(
            people_targets(&[], "@me:x", Some("@me:x")),
            Vec::<String>::new()
        );
        assert_eq!(typed_id(" @b:x ", None).as_deref(), Some("@b:x"));
    }

    #[test]
    fn the_main_button_names_what_it_makes() {
        assert_eq!(action(Kind::VoiceRoom), "Create Room");
        assert_eq!(action(Kind::Space), "Create Space");
    }
}
