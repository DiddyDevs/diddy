//! "Space Members" in the settings of a room or space: the join rules to
//! choose from, whose members get in, and how the settings say so.

use diddy_core::space_access::spaces_to_allow;
use diddy_core::{AllowedMembers, JoinRuleSetting, JoinRuleSupport, RoomSummary, SpaceSummary};
use diddy_i18n::{t, tn};

use crate::rail::{RailSelection, space_and_below};

/// The spaces whose members get in, or would: those the join rules name, else
/// the ones the room belongs to. `declared` are the ones it says it is in.
pub fn allowed_spaces(
    room_id: &str,
    allowed: &AllowedMembers,
    declared: &[String],
    spaces: &[SpaceSummary],
    open: &RailSelection,
) -> Vec<String> {
    if !allowed.spaces.is_empty() {
        return allowed.spaces.clone();
    }
    let listing: Vec<String> = spaces
        .iter()
        .filter(|space| space.children.iter().any(|child| child == room_id))
        .map(|space| space.id.clone())
        .collect();
    let open = match open {
        RailSelection::Space(id) => space_and_below(id, spaces),
        RailSelection::Home | RailSelection::Inbox => Vec::new(),
    };
    spaces_to_allow(&listing, declared, &open)
}

/// The join rules to choose from: those the version knows, and "Space Members"
/// only if there is a space to name. A rule that could not be chosen here is
/// listed while it is the current one, so the select shows it.
pub fn join_options(
    support: JoinRuleSupport,
    in_space: bool,
    current: JoinRuleSetting,
) -> Vec<JoinRuleSetting> {
    [
        (JoinRuleSetting::Invite, true),
        (JoinRuleSetting::Knock, support.knock),
        (JoinRuleSetting::Restricted, in_space && support.restricted),
        (
            JoinRuleSetting::KnockRestricted,
            in_space && support.knock_restricted,
        ),
        (JoinRuleSetting::Public, true),
        (JoinRuleSetting::Other, false),
    ]
    .into_iter()
    .filter(|(rule, offered)| *offered || *rule == current)
    .map(|(rule, _)| rule)
    .collect()
}

/// "Rust", "Rust and Garden", "Rust, Garden and 2 spaces you are not in".
pub fn space_names(ids: &[String], spaces: &[SpaceSummary], rooms: &[RoomSummary]) -> String {
    let name = |id: &String| {
        let space = spaces.iter().find(|space| space.id == *id);
        space.map(|space| space.name.clone()).or_else(|| {
            // Naming a room instead of a space works as well.
            let room = rooms.iter().find(|room| room.id == *id);
            room.map(|room| room.title().to_owned())
        })
    };
    let mut names: Vec<String> = ids.iter().filter_map(name).collect();
    let unknown = ids.len() - names.len();
    if unknown > 0 {
        names.push(tn!(
            "{{count}} space you are not in",
            "{{count}} spaces you are not in",
            unknown
        ));
    }
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => {
            t!(
                "{{names}} and {{last}}",
                names = rest.join(", "),
                last = last
            )
        }
        Some((only, _)) => only.clone(),
        None => String::new(),
    }
}

/// Who gets in as a member of a space, or would, and what stands in the way.
/// `spaces` are the names of those whose members it is about.
pub fn space_members_notes(
    current: JoinRuleSetting,
    support: JoinRuleSupport,
    allowed: &AllowedMembers,
    spaces: &str,
) -> Vec<String> {
    let mut notes = Vec::new();
    if current.lets_space_members_in() {
        if allowed.spaces.is_empty() {
            notes
                .push(t!("No space is named, so only people who are invited can join.").to_owned());
        } else {
            notes.push(t!("Members of {{spaces}} can join.", spaces = spaces));
        }
        if allowed.other {
            notes.push(
                t!("There are other conditions too, which Diddy does not know. They are lost when you choose a rule without space members.")
                    .to_owned(),
            );
        }
    } else if !spaces.is_empty() {
        notes.push(if support.restricted {
            t!(
                "“Space Members” are the members of {{spaces}}.",
                spaces = spaces
            )
        } else {
            t!("“Space Members” needs a newer room version.").to_owned()
        });
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use JoinRuleSetting::{Invite, Knock, KnockRestricted, Other, Public, Restricted};

    const NEW: JoinRuleSupport = JoinRuleSupport {
        knock: true,
        restricted: true,
        knock_restricted: true,
    };
    const V8: JoinRuleSupport = JoinRuleSupport {
        knock_restricted: false,
        ..NEW
    };
    const V7: JoinRuleSupport = JoinRuleSupport {
        restricted: false,
        ..V8
    };
    const V6: JoinRuleSupport = JoinRuleSupport { knock: false, ..V7 };

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    fn space(id: &str, name: &str, children: &[&str]) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            name: name.into(),
            avatar_url: None,
            topic: None,
            parent_ids: Vec::new(),
            children: ids(children),
        }
    }

    #[test]
    fn a_room_offers_what_its_version_and_place_allow() {
        assert_eq!(
            join_options(NEW, true, Invite),
            [Invite, Knock, Restricted, KnockRestricted, Public]
        );
        assert_eq!(
            join_options(V8, true, Invite),
            [Invite, Knock, Restricted, Public]
        );
        assert_eq!(join_options(V7, true, Invite), [Invite, Knock, Public]);
        assert_eq!(join_options(V6, true, Public), [Invite, Public]);
        // Members of what? The rule would let nobody in.
        assert_eq!(join_options(NEW, false, Invite), [Invite, Knock, Public]);
    }

    #[test]
    fn a_rule_from_elsewhere_is_listed_only_while_it_is_set() {
        assert_eq!(join_options(V6, false, Knock), [Invite, Knock, Public]);
        assert_eq!(
            join_options(V6, false, Restricted),
            [Invite, Restricted, Public]
        );
        assert_eq!(join_options(V6, false, Other), [Invite, Public, Other]);
    }

    #[test]
    fn the_spaces_named_win_over_the_ones_that_list_the_room() {
        let spaces = [
            space("!top:x", "Top", &["!sub:x"]),
            space("!sub:x", "Sub", &["!r:x"]),
            space("!stranger:y", "Stranger", &["!r:x"]),
        ];
        let home = RailSelection::Home;
        let top = RailSelection::Space("!top:x".into());
        for (declared, allowed, open, expected) in [
            (&[][..], &["!old:x"][..], &top, &["!old:x"][..]),
            (&["!stranger:y"], &[], &top, &["!stranger:y"]),
            // The open space counts with those below it.
            (&[], &[], &top, &["!sub:x"]),
            (&[], &[], &home, &["!sub:x", "!stranger:y"]),
        ] {
            let allowed = AllowedMembers {
                spaces: ids(allowed),
                other: false,
            };
            assert_eq!(
                allowed_spaces("!r:x", &allowed, &ids(declared), &spaces, open),
                ids(expected)
            );
        }
    }

    #[test]
    fn spaces_go_by_their_names() {
        let spaces = [space("!a:x", "Rust", &[]), space("!b:x", "Garden", &[])];
        let room = RoomSummary {
            id: "!c:x".into(),
            name: "Lounge".into(),
            ..RoomSummary::default()
        };
        let names = |list: &[&str]| space_names(&ids(list), &spaces, std::slice::from_ref(&room));
        assert_eq!(names(&[]), "");
        assert_eq!(names(&["!a:x"]), "Rust");
        assert_eq!(names(&["!a:x", "!c:x"]), "Rust and Lounge");
        assert_eq!(names(&["!gone:x"]), "1 space you are not in");
        assert_eq!(
            names(&["!gone:x", "!a:x", "!b:x", "!else:x"]),
            "Rust, Garden and 2 spaces you are not in"
        );
    }

    #[test]
    fn the_settings_say_whose_members_get_in() {
        let named = AllowedMembers {
            spaces: ids(&["!a:x"]),
            other: false,
        };
        let nobody = AllowedMembers::default();
        let notes = |current, support, allowed: &AllowedMembers, spaces: &str| {
            space_members_notes(current, support, allowed, spaces)
        };
        for current in [Restricted, KnockRestricted] {
            assert_eq!(
                notes(current, NEW, &named, "Rust"),
                ["Members of Rust can join."]
            );
        }
        // The old Diddy could leave a room like this.
        assert_eq!(
            notes(Restricted, NEW, &nobody, "Rust"),
            ["No space is named, so only people who are invited can join."]
        );
        let unknown = AllowedMembers {
            other: true,
            ..named.clone()
        };
        assert_eq!(notes(Restricted, NEW, &unknown, "Rust").len(), 2);
        assert_eq!(
            notes(Invite, NEW, &nobody, "Rust"),
            ["“Space Members” are the members of Rust."]
        );
        assert_eq!(
            notes(Invite, V7, &nobody, "Rust"),
            ["“Space Members” needs a newer room version."]
        );
        assert!(notes(Invite, NEW, &nobody, "").is_empty());
    }
}
