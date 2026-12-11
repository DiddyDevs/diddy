//! The choices of the "create room" and "create space" dialogs and the room
//! state they stand for, as the previous client builds it
//! (`create-room/utils.ts`).

use serde_json::{Map, Value, json};

/// Who can join.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoomAccess {
    /// Members of the space it is created in.
    Restricted,
    /// Whoever is invited.
    #[default]
    Private,
    /// Anyone with the address.
    Public,
}

/// The options both dialogs have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateOptions {
    /// Others may ask to be let in.
    pub knock: bool,
    /// Users of other servers can join. Cannot be changed later.
    pub federate: bool,
    /// The room version; `None` for the server's default.
    pub version: Option<String>,
    /// Further founders, for the versions that have them.
    pub creators: Vec<String>,
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            knock: false,
            federate: true,
            version: None,
            creators: Vec::new(),
        }
    }
}

/// The room versions the server offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomVersions {
    pub default: String,
    /// Including the default, oldest first.
    pub available: Vec<String>,
}

/// Oldest first: the numbered versions by number, then the others by name.
pub fn sort_versions(versions: &mut [String]) {
    versions.sort_by_cached_key(|version| {
        let number = version.parse::<u32>().ok();
        (number.is_none(), number, version.clone())
    });
}

/// Whether the version is none of `1..=last`. An unknown one (a server that
/// did not say, or an unstable version) counts as new.
fn newer_than(version: &str, last: u32) -> bool {
    !version
        .parse::<u32>()
        .is_ok_and(|number| (1..=last).contains(&number))
}

/// Joining by membership of a space came with version 8.
pub fn restricted_supported(version: &str) -> bool {
    newer_than(version, 7)
}

/// Whether others can ask to join a room with this access: knocking came
/// with version 7, together with space membership with version 10. A public
/// room needs none.
pub fn can_knock(access: RoomAccess, version: &str) -> bool {
    match access {
        RoomAccess::Private => newer_than(version, 6),
        RoomAccess::Restricted => newer_than(version, 9),
        RoomAccess::Public => false,
    }
}

/// Further founders came with version 12. Not offered while the version is
/// unknown.
pub fn creators_supported(version: &str) -> bool {
    !version.is_empty() && newer_than(version, 11)
}

/// The content of `m.room.join_rules`. Restricted access without a space to
/// restrict it to is invite-only.
pub fn join_rules(access: RoomAccess, space_id: Option<&str>, knock: bool) -> Value {
    match (access, space_id) {
        (RoomAccess::Public, _) => json!({ "join_rule": "public" }),
        (RoomAccess::Restricted, Some(space)) => json!({
            "join_rule": if knock { "knock_restricted" } else { "restricted" },
            "allow": [{ "type": "m.room_membership", "room_id": space }],
        }),
        _ => json!({ "join_rule": if knock { "knock" } else { "invite" } }),
    }
}

/// The `creation_content` of `createRoom`; `None` if there is nothing to
/// say.
pub fn creation_content(room_type: Option<&str>, options: &CreateOptions) -> Option<Value> {
    let mut content = Map::new();
    if let Some(room_type) = room_type {
        content.insert("type".into(), room_type.into());
    }
    if !options.federate {
        content.insert("m.federate".into(), false.into());
    }
    if !options.creators.is_empty() {
        content.insert(
            "additional_creators".into(),
            options.creators.clone().into(),
        );
    }
    (!content.is_empty()).then_some(Value::Object(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_sorted_by_number() {
        let mut versions: Vec<String> = ["11", "2", "org.example", "10", "9"]
            .map(String::from)
            .into();
        sort_versions(&mut versions);
        assert_eq!(versions, ["2", "9", "10", "11", "org.example"]);
    }

    #[test]
    fn features_depend_on_the_version() {
        assert!(!restricted_supported("7"));
        assert!(restricted_supported("8"));
        assert!(restricted_supported("org.matrix.new"));
        assert!(!can_knock(RoomAccess::Private, "6"));
        assert!(can_knock(RoomAccess::Private, "7"));
        assert!(!can_knock(RoomAccess::Restricted, "9"));
        assert!(can_knock(RoomAccess::Restricted, "10"));
        assert!(!can_knock(RoomAccess::Public, "11"));
        assert!(!creators_supported("11"));
        assert!(creators_supported("12"));
        assert!(!creators_supported(""));
    }

    #[test]
    fn join_rules_follow_access_and_knocking() {
        let space = Some("!s:a.org");
        assert_eq!(
            join_rules(RoomAccess::Public, space, true),
            json!({ "join_rule": "public" })
        );
        assert_eq!(
            join_rules(RoomAccess::Private, space, false),
            json!({ "join_rule": "invite" })
        );
        assert_eq!(
            join_rules(RoomAccess::Private, None, true),
            json!({ "join_rule": "knock" })
        );
        assert_eq!(
            join_rules(RoomAccess::Restricted, space, false),
            json!({
                "join_rule": "restricted",
                "allow": [{ "type": "m.room_membership", "room_id": "!s:a.org" }],
            })
        );
        assert_eq!(
            join_rules(RoomAccess::Restricted, space, true)["join_rule"],
            "knock_restricted"
        );
        assert_eq!(
            join_rules(RoomAccess::Restricted, None, false),
            json!({ "join_rule": "invite" })
        );
    }

    #[test]
    fn creation_content_only_says_what_differs() {
        let options = CreateOptions::default();
        assert_eq!(creation_content(None, &options), None);
        assert_eq!(
            creation_content(Some("m.space"), &options),
            Some(json!({ "type": "m.space" }))
        );
        let options = CreateOptions {
            federate: false,
            creators: vec!["@b:a.org".into()],
            ..options
        };
        assert_eq!(
            creation_content(None, &options),
            Some(json!({ "m.federate": false, "additional_creators": ["@b:a.org"] }))
        );
    }
}
