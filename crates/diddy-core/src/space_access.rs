//! Who gets into a room by being a member of a space: which spaces its join
//! rules name, which ones they would name, and what to write.

use matrix_sdk::ruma::room_version_rules::AuthorizationRules;
use serde_json::{Value, json};

/// The kind of condition that names a room or space.
const MEMBERSHIP: &str = "m.room_membership";

/// The join rules beyond "invite" and "public" that a room's version knows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JoinRuleSupport {
    /// Asking to be invited.
    pub knock: bool,
    /// Joining as a member of a space.
    pub restricted: bool,
    /// Both together.
    pub knock_restricted: bool,
}

impl JoinRuleSupport {
    pub(crate) fn of(rules: &AuthorizationRules) -> Self {
        Self {
            knock: rules.knocking,
            restricted: rules.restricted_join_rule,
            knock_restricted: rules.knock_restricted_join_rule,
        }
    }
}

/// The conditions under which a room lets people in without an invitation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AllowedMembers {
    /// The rooms and spaces whose members may join.
    pub spaces: Vec<String>,
    /// Whether there are conditions of a kind this client does not know.
    pub other: bool,
}

impl AllowedMembers {
    /// Reads the content of `m.room.join_rules`.
    pub(crate) fn read(content: &Value) -> Self {
        let mut allowed = Self::default();
        for rule in content["allow"].as_array().into_iter().flatten() {
            match rule["room_id"].as_str() {
                Some(id) if rule["type"] == MEMBERSHIP => allowed.spaces.push(id.to_owned()),
                _ => allowed.other = true,
            }
        }
        allowed
    }
}

/// The spaces to let the members of in, for a room that names none yet:
/// those it says it belongs to (`declared`), as long as they list it, else
/// those that list it within the space the user has open (`open`, with the
/// spaces below it), else all that list it. Anyone can list a room in a space
/// of their own, so what the room says comes first.
pub fn spaces_to_allow(listing: &[String], declared: &[String], open: &[String]) -> Vec<String> {
    let within = |spaces: &[String]| -> Vec<String> {
        let listed = listing.iter().filter(|id| spaces.contains(id));
        listed.cloned().collect()
    };
    [within(declared), within(open)]
        .into_iter()
        .find(|spaces| !spaces.is_empty())
        .unwrap_or_else(|| listing.to_vec())
}

/// The content of `m.room.join_rules` that lets the members of spaces in,
/// and with `knock` everybody else ask. Everything `current` says stays, also
/// what this client does not know; only if it names no space yet, `spaces` are
/// added. `None` if there is no space to name.
pub(crate) fn let_space_members_in(
    current: &Value,
    spaces: &[String],
    knock: bool,
) -> Option<Value> {
    let mut content = current.as_object().cloned().unwrap_or_default();
    let mut allow = content
        .get("allow")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if AllowedMembers::read(current).spaces.is_empty() {
        if spaces.is_empty() {
            return None;
        }
        let named = |id: &String| json!({ "type": MEMBERSHIP, "room_id": id });
        allow.extend(spaces.iter().map(named));
    }
    let rule = if knock {
        "knock_restricted"
    } else {
        "restricted"
    };
    content.insert("join_rule".into(), rule.into());
    content.insert("allow".into(), allow.into());
    Some(content.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    fn member_of(id: &str) -> Value {
        json!({ "type": "m.room_membership", "room_id": id })
    }

    #[test]
    fn what_a_version_knows_follows_its_number() {
        let support = |knock, restricted, knock_restricted| JoinRuleSupport {
            knock,
            restricted,
            knock_restricted,
        };
        for (rules, expected) in [
            (AuthorizationRules::V6, support(false, false, false)),
            (AuthorizationRules::V7, support(true, false, false)),
            (AuthorizationRules::V8, support(true, true, false)),
            (AuthorizationRules::V10, support(true, true, true)),
        ] {
            assert_eq!(JoinRuleSupport::of(&rules), expected);
        }
    }

    #[test]
    fn a_room_that_names_no_space_lets_in_the_ones_it_belongs_to() {
        for current in [Value::Null, json!({ "join_rule": "invite" })] {
            assert_eq!(
                let_space_members_in(&current, &ids(&["!a:x", "!b:x"]), false),
                Some(json!({
                    "join_rule": "restricted",
                    "allow": [member_of("!a:x"), member_of("!b:x")],
                }))
            );
            // The rule alone would let nobody in and still promise it.
            assert_eq!(let_space_members_in(&current, &[], false), None);
        }
    }

    #[test]
    fn conditions_that_are_there_stay() {
        let unknown = json!({ "type": "org.example.badge", "badge": "gold" });
        let current = json!({
            "join_rule": "restricted",
            "allow": [member_of("!old:x"), unknown],
            "org.example.note": 1,
        });
        // Changing whether others may ask lets no further space in.
        assert_eq!(
            let_space_members_in(&current, &ids(&["!new:x"]), true),
            Some(json!({
                "join_rule": "knock_restricted",
                "allow": [member_of("!old:x"), unknown],
                "org.example.note": 1,
            }))
        );
        let only_unknown = json!({ "join_rule": "restricted", "allow": [unknown] });
        assert_eq!(
            let_space_members_in(&only_unknown, &ids(&["!new:x"]), false),
            Some(json!({
                "join_rule": "restricted",
                "allow": [unknown, member_of("!new:x")],
            }))
        );
    }

    #[test]
    fn the_spaces_named_are_read_and_the_rest_is_noticed() {
        assert_eq!(
            AllowedMembers::read(&Value::Null),
            AllowedMembers::default()
        );
        let read = |allow: Value| AllowedMembers::read(&json!({ "allow": allow }));
        assert_eq!(
            read(json!([member_of("!a:x"), member_of("!b:x")])),
            AllowedMembers {
                spaces: ids(&["!a:x", "!b:x"]),
                other: false,
            }
        );
        for unknown in [
            json!({ "type": "org.example.badge", "room_id": "!a:x" }),
            json!({ "type": "m.room_membership" }),
            json!("?"),
        ] {
            assert_eq!(
                read(json!([unknown])),
                AllowedMembers {
                    spaces: Vec::new(),
                    other: true,
                }
            );
        }
    }

    #[test]
    fn a_space_the_room_does_not_belong_to_comes_last() {
        let listing = ids(&["!stranger:y", "!team:x", "!club:x"]);
        let club = ids(&["!club:x"]);
        // What the room says, also if another space is open.
        assert_eq!(
            spaces_to_allow(&listing, &ids(&["!team:x", "!left:x"]), &club),
            ids(&["!team:x"])
        );
        // A parent that no longer lists the room does not count.
        assert_eq!(spaces_to_allow(&listing, &ids(&["!left:x"]), &club), club);
        assert_eq!(spaces_to_allow(&listing, &[], &club), club);
        assert_eq!(spaces_to_allow(&listing, &[], &[]), listing);
        assert!(spaces_to_allow(&[], &club, &club).is_empty());
    }
}
