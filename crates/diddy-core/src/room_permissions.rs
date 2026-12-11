//! Power levels and roles of a room: the rules behind the "Permissions" page
//! of the room settings. `m.room.power_levels` is handled as JSON, so keys
//! this client does not know survive a write. Pure; the glue is in
//! `room_settings.rs`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::senders::{PowerTag, parse_tags, power_tag};

/// The largest integer Matrix events may carry (and its negative).
const MAX_LEVEL: i64 = (1 << 53) - 1;
/// Longer role names are cut when read, so none longer are written.
pub const MAX_ROLE_NAME: usize = 40;
/// The roles every room has: Admin, Moderator and Member.
const BUILT_IN_LEVELS: [i64; 3] = [100, 50, 0];
/// The colours a new role can be given, those of the built-in roles.
pub const ROLE_COLORS: [&str; 7] = [
    "#0088ff", "#2fb556", "#91cfdf", "#5b5fe0", "#ff6a7f", "#ff6a00", "#888888",
];

/// Where a permission is written in `m.room.power_levels`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    /// The level of everybody who is not listed.
    UsersDefault,
}

impl Permission {
    /// The level it has in `content`, or the specification's default.
    pub fn level_in(self, content: &Value) -> i64 {
        match self {
            Self::UsersDefault => content["users_default"].as_i64().unwrap_or(0),
        }
    }

    fn write(self, content: &mut Map<String, Value>, level: i64) {
        match self {
            Self::UsersDefault => {
                content.insert("users_default".to_owned(), json!(level));
            }
        }
    }
}

/// A role: a power level with a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub level: i64,
    pub tag: PowerTag,
}

/// A role to add, already checked by [`check_new_role`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRole {
    pub level: i64,
    pub name: String,
    pub color: Option<String>,
}

/// What the "Permissions" page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomRoles {
    /// The room's creators in rooms where they are above every level.
    pub founders: Vec<String>,
    /// Highest first.
    pub roles: Vec<Role>,
    /// The levels the room's own tags event names.
    pub named: BTreeSet<i64>,
    /// The content of `m.room.power_levels`.
    pub levels: Value,
    /// The user's own level; `None` for a founder.
    pub own_level: Option<i64>,
}

impl RoomRoles {
    /// `levels` and `tags` are the contents of `m.room.power_levels` and the
    /// tags event, both possibly `Null`.
    pub fn new(levels: Value, tags: &Value, founders: Vec<String>, user_id: &str) -> Self {
        let room_tags = parse_tags(tags);
        let own_level = (!founders.iter().any(|founder| founder == user_id)).then(|| {
            levels["users"][user_id]
                .as_i64()
                .unwrap_or_else(|| Permission::UsersDefault.level_in(&levels))
        });
        Self {
            roles: roles(&levels, &room_tags),
            named: room_tags.keys().copied().collect(),
            founders,
            levels,
            own_level,
        }
    }

    pub fn level(&self, permission: Permission) -> i64 {
        permission.level_in(&self.levels)
    }

    /// The role of a level, also of one no role has.
    pub fn tag(&self, level: i64) -> PowerTag {
        match self.roles.iter().find(|role| role.level == level) {
            Some(role) => role.tag.clone(),
            None => power_tag(level, &BTreeMap::new()),
        }
    }

    /// The roles the user may give a permission: none above their own level.
    pub fn assignable(&self) -> Vec<&Role> {
        self.roles
            .iter()
            .filter(|role| self.own_level.is_none_or(|own| role.level <= own))
            .collect()
    }

    /// Why the user may not change a permission that is at `current`.
    pub fn locked(&self, current: i64) -> Option<String> {
        let own = self.own_level?;
        (current > own)
            .then(|| format!("You need power level {current} to change this; yours is {own}."))
    }

    /// The highest level a new role may have, if there is a limit.
    pub fn max_new_level(&self) -> Option<i64> {
        self.own_level
    }
}

/// Every number in the power levels, at any depth: these are the levels that
/// can come up as somebody's level or as a permission.
fn used_levels(content: &Value) -> BTreeSet<i64> {
    fn walk(value: &Value, out: &mut BTreeSet<i64>) {
        match value {
            Value::Number(number) => out.extend(number.as_i64()),
            Value::Object(map) => map.values().for_each(|value| walk(value, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(content, &mut out);
    out
}

/// The roles of a room, highest first: Admin, Moderator and Member, those the
/// room named, and every other level its power levels use.
fn roles(levels: &Value, room_tags: &BTreeMap<i64, PowerTag>) -> Vec<Role> {
    let mut all = used_levels(levels);
    all.extend(BUILT_IN_LEVELS);
    all.extend(room_tags.keys());
    all.into_iter()
        .rev()
        .map(|level| Role {
            level,
            tag: power_tag(level, room_tags),
        })
        .collect()
}

/// Checks what was typed into the "New Power Level" form.
pub fn check_new_role(
    room: &RoomRoles,
    name: &str,
    level: &str,
    color: Option<&str>,
) -> Result<NewRole, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the role a name.".to_owned());
    }
    if name.chars().count() > MAX_ROLE_NAME {
        return Err(format!(
            "A name can have at most {MAX_ROLE_NAME} characters."
        ));
    }
    if name.chars().any(char::is_control) {
        return Err("A name cannot contain control characters.".to_owned());
    }
    let level: i64 = level
        .trim()
        .parse()
        .ok()
        .filter(|level| (-MAX_LEVEL..=MAX_LEVEL).contains(level))
        .ok_or("Enter a whole number as the power, such as 75.")?;
    if room.named.contains(&level) || BUILT_IN_LEVELS.contains(&level) {
        return Err(format!(
            "Power {level} already is the role {}.",
            room.tag(level).name
        ));
    }
    if let Some(max) = room.max_new_level()
        && level > max
    {
        return Err(format!("The power can be at most your own, {max}."));
    }
    Ok(NewRole {
        level,
        name: name.to_owned(),
        color: color.map(str::to_owned),
    })
}

/// The content of the tags event with `role` added; everything else in it,
/// such as role icons, is kept.
pub(crate) fn with_role(tags: &Value, role: &NewRole) -> Value {
    let mut content = tags.as_object().cloned().unwrap_or_default();
    let mut tag = Map::new();
    tag.insert("name".to_owned(), json!(role.name));
    if let Some(color) = &role.color {
        tag.insert("color".to_owned(), json!(color));
    }
    content.insert(role.level.to_string(), Value::Object(tag));
    Value::Object(content)
}

/// The content of `m.room.power_levels` with `changes` made, or why a user at
/// `own_level` may not make them: nobody may change a level above their own,
/// or set one above it. `None` as `own_level` is a founder.
pub(crate) fn with_permissions(
    content: &Value,
    changes: &[(Permission, i64)],
    own_level: Option<i64>,
) -> Result<Value, String> {
    let mut next = content.as_object().cloned().unwrap_or_default();
    for &(permission, level) in changes {
        let current = permission.level_in(content);
        if !(-MAX_LEVEL..=MAX_LEVEL).contains(&level) {
            return Err("That power level is out of range.".to_owned());
        }
        if let Some(own) = own_level
            && current != level
            && (current > own || level > own)
        {
            let needed = current.max(level);
            return Err(format!(
                "You need power level {needed} for this change; yours is {own}."
            ));
        }
        permission.write(&mut next, level);
    }
    Ok(Value::Object(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "@me:x.org";

    fn room(levels: Value, tags: Value) -> RoomRoles {
        RoomRoles::new(levels, &tags, Vec::new(), ME)
    }

    fn names(roles: &[Role]) -> Vec<(i64, &str)> {
        roles
            .iter()
            .map(|role| (role.level, role.tag.name.as_str()))
            .collect()
    }

    #[test]
    fn every_room_has_admin_moderator_and_member() {
        let room = room(Value::Null, Value::Null);
        assert_eq!(
            names(&room.roles),
            [(100, "Admin"), (50, "Moderator"), (0, "Member")]
        );
        assert_eq!(room.level(Permission::UsersDefault), 0);
    }

    #[test]
    fn named_and_used_levels_are_roles_too_highest_first() {
        let room = room(
            json!({"users": {ME: 75}, "events": {"m.room.name": 25}}),
            json!({"30": {"name": "Helper"}, "100": {"name": "Boss"}}),
        );
        assert_eq!(
            names(&room.roles),
            [
                (100, "Boss"),
                (75, "Moderator 75"),
                (50, "Moderator"),
                (30, "Helper"),
                (25, "Member 25"),
                (0, "Member"),
            ]
        );
        assert_eq!(room.own_level, Some(75));
        assert_eq!(room.tag(60).name, "Moderator 60");
    }

    #[test]
    fn nobody_gives_or_changes_levels_above_their_own() {
        let room = room(json!({"users": {ME: 50}}), Value::Null);
        let offered: Vec<i64> = room.assignable().iter().map(|role| role.level).collect();
        assert_eq!(offered, [50, 0]);
        assert_eq!(room.locked(50), None);
        assert_eq!(
            room.locked(100).as_deref(),
            Some("You need power level 100 to change this; yours is 50.")
        );
    }

    #[test]
    fn founders_are_above_every_level() {
        let room = RoomRoles::new(Value::Null, &Value::Null, vec![ME.to_owned()], ME);
        assert_eq!(room.own_level, None);
        assert_eq!(room.assignable().len(), 3);
        assert_eq!(room.locked(9001), None);
        assert!(check_new_role(&room, "Owner", "9000", None).is_ok());
    }

    #[test]
    fn a_new_role_needs_a_name_and_a_free_level() {
        let room = room(
            json!({"users": {ME: 100, "@a:x.org": 20}}),
            json!({"30": {"name": "Helper"}}),
        );
        assert_eq!(
            check_new_role(&room, " Bot ", " 75 ", Some("#888888")),
            Ok(NewRole {
                level: 75,
                name: "Bot".to_owned(),
                color: Some("#888888".to_owned()),
            })
        );
        // A level that is in use but has no name yet can be named.
        assert!(check_new_role(&room, "Regular", "20", None).is_ok());
        assert!(check_new_role(&room, "Muted", "-1", None).is_ok());
        for (name, level, error) in [
            ("  ", "75", "Give the role a name."),
            ("Bot", "", "Enter a whole number as the power, such as 75."),
            (
                "Bot",
                "7.5",
                "Enter a whole number as the power, such as 75.",
            ),
            (
                "Bot",
                "9007199254740992",
                "Enter a whole number as the power, such as 75.",
            ),
            ("Bot", "30", "Power 30 already is the role Helper."),
            ("Bot", "50", "Power 50 already is the role Moderator."),
            ("Bot", "101", "The power can be at most your own, 100."),
        ] {
            assert_eq!(
                check_new_role(&room, name, level, None),
                Err(error.to_owned()),
                "{name:?} {level:?}"
            );
        }
        assert!(check_new_role(&room, &"x".repeat(41), "75", None).is_err());
    }

    #[test]
    fn adding_a_role_keeps_the_others() {
        let tags = json!({"100": {"name": "Boss", "icon": {"key": "👑"}}});
        let role = NewRole {
            level: 75,
            name: "Bot".to_owned(),
            color: None,
        };
        assert_eq!(
            with_role(&tags, &role),
            json!({
                "100": {"name": "Boss", "icon": {"key": "👑"}},
                "75": {"name": "Bot"},
            })
        );
        assert_eq!(
            with_role(&Value::Null, &role),
            json!({"75": {"name": "Bot"}})
        );
    }

    #[test]
    fn changes_keep_unknown_keys_and_respect_ones_own_level() {
        let content = json!({"users_default": 0, "org.example.key": true});
        let next = with_permissions(&content, &[(Permission::UsersDefault, 50)], Some(50));
        assert_eq!(
            next,
            Ok(json!({"users_default": 50, "org.example.key": true}))
        );
        assert_eq!(
            with_permissions(&content, &[(Permission::UsersDefault, 100)], Some(50)),
            Err("You need power level 100 for this change; yours is 50.".to_owned())
        );
        let high = json!({"users_default": 100});
        assert!(with_permissions(&high, &[(Permission::UsersDefault, 0)], Some(50)).is_err());
        assert!(with_permissions(&high, &[(Permission::UsersDefault, 0)], None).is_ok());
    }
}
