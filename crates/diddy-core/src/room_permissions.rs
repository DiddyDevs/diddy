//! Power levels and roles of a room: the rules behind the "Permissions" page
//! of the room settings. `m.room.power_levels` is handled as JSON, so keys
//! this client does not know survive a write. Pure; the glue is in
//! `room_settings.rs`.

use diddy_i18n::t_mark;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::call_permissions::CallEventType;
use crate::senders::{POWER_LEVEL_TAGS_EVENT, PowerTag, parse_tags, power_tag, tag_icon_key};

/// The largest integer Matrix events may carry (and its negative).
const MAX_LEVEL: i64 = (1 << 53) - 1;
/// Longer role names are cut when read, so none longer are written.
pub const MAX_ROLE_NAME: usize = 40;
/// The roles every room has: Admin, Moderator and Member.
const BUILT_IN_LEVELS: [i64; 3] = [100, 50, 0];
/// The colours a new role can be given.
/// Those of the usual roles first. All stay readable on light and dark.
pub const ROLE_COLORS: [&str; 8] = [
    "#a567d6", "#d9574a", "#23998a", "#7b879c", "#3d86d8", "#55983c", "#bd7a1a", "#d0578f",
];

/// Where a permission is written in `m.room.power_levels`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    /// The level of everybody who is not listed.
    UsersDefault,
    /// Sending a message event of this type.
    Message(&'static str),
    /// Sending a state event of this type.
    State(&'static str),
    /// Sending message events that have no level of their own.
    OtherMessages,
    /// Sending state events that have no level of their own.
    OtherSettings,
    Invite,
    Kick,
    Ban,
    /// Deleting other people's messages.
    Redact,
    /// Notifying everybody with `@room`.
    PingRoom,
    /// Starting and joining calls: all the events a call needs.
    Calls,
}

impl Permission {
    /// The level it has in `content`, or the specification's default.
    pub fn level_in(self, content: &Value) -> i64 {
        let top = |key: &str, default| content[key].as_i64().unwrap_or(default);
        let event = |kind: &str, fallback: Self| {
            content["events"][kind]
                .as_i64()
                .unwrap_or_else(|| fallback.level_in(content))
        };
        match self {
            Self::UsersDefault => top("users_default", 0),
            Self::OtherMessages => top("events_default", 0),
            Self::OtherSettings => top("state_default", 50),
            Self::Invite => top("invite", 0),
            Self::Kick => top("kick", 50),
            Self::Ban => top("ban", 50),
            Self::Redact => top("redact", 50),
            Self::PingRoom => content["notifications"]["room"].as_i64().unwrap_or(50),
            Self::Message(kind) => event(kind, Self::OtherMessages),
            Self::State(kind) => event(kind, Self::OtherSettings),
            // A call needs every one of them, so the highest counts.
            Self::Calls => call_events()
                .map(|part| part.level_in(content))
                .into_iter()
                .max()
                .unwrap_or_default(),
        }
    }

    fn write(self, content: &mut Map<String, Value>, level: i64) {
        let (parent, key) = match self {
            Self::UsersDefault => (None, "users_default"),
            Self::OtherMessages => (None, "events_default"),
            Self::OtherSettings => (None, "state_default"),
            Self::Invite => (None, "invite"),
            Self::Kick => (None, "kick"),
            Self::Ban => (None, "ban"),
            Self::Redact => (None, "redact"),
            Self::PingRoom => (Some("notifications"), "room"),
            Self::Message(kind) | Self::State(kind) => (Some("events"), kind),
            Self::Calls => {
                for part in call_events() {
                    part.write(content, level);
                }
                return;
            }
        };
        let target = match parent {
            None => content,
            Some(parent) => {
                let entry = content.entry(parent).or_insert_with(|| json!({}));
                if !entry.is_object() {
                    *entry = json!({});
                }
                entry.as_object_mut().expect("just made an object")
            }
        };
        target.insert(key.to_owned(), json!(level));
    }

    /// Whether it has no entry of its own and takes its level from `default`.
    fn follows(self, content: &Value, default: Self) -> bool {
        let missing = |kind: &str| content["events"][kind].as_i64().is_none();
        match self {
            Self::Message(kind) => default == Self::OtherMessages && missing(kind),
            Self::State(kind) => default == Self::OtherSettings && missing(kind),
            Self::Calls => call_events()
                .into_iter()
                .any(|part| part.follows(content, default)),
            _ => false,
        }
    }
}

/// The events a call needs, in both formats.
fn call_events() -> [Permission; 3] {
    [
        Permission::State(CallEventType::LegacyMember.name()),
        Permission::State(CallEventType::Slot.name()),
        Permission::Message(CallEventType::Member.name()),
    ]
}

/// One row of the "Permissions" page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PermissionItem {
    pub name: &'static str,
    pub permission: Permission,
}

/// Rows under one title.
#[derive(Clone, Copy, Debug)]
pub struct PermissionGroup {
    /// English, as the items' names; shown with [`diddy_i18n::text`].
    pub name: &'static str,
    pub items: &'static [PermissionItem],
}

/// The rows of a room, what is used most first.
const ROOM_GROUPS: &[PermissionGroup] = &[
    PermissionGroup {
        name: t_mark!("Messages"),
        items: &[
            PermissionItem {
                name: t_mark!("Send messages"),
                permission: Permission::Message("m.room.message"),
            },
            PermissionItem {
                name: t_mark!("Send stickers"),
                permission: Permission::Message("m.sticker"),
            },
            PermissionItem {
                name: t_mark!("React to messages"),
                permission: Permission::Message("m.reaction"),
            },
            PermissionItem {
                name: t_mark!("Delete own messages"),
                permission: Permission::Message("m.room.redaction"),
            },
            PermissionItem {
                name: t_mark!("Notify everyone with @room"),
                permission: Permission::PingRoom,
            },
            PermissionItem {
                name: t_mark!("Start and join calls"),
                permission: Permission::Calls,
            },
            PermissionItem {
                name: t_mark!("Send other events"),
                permission: Permission::OtherMessages,
            },
        ],
    },
    PermissionGroup {
        name: t_mark!("Moderation"),
        items: &[
            PermissionItem {
                name: t_mark!("Invite people"),
                permission: Permission::Invite,
            },
            PermissionItem {
                name: t_mark!("Remove people"),
                permission: Permission::Kick,
            },
            PermissionItem {
                name: t_mark!("Ban people"),
                permission: Permission::Ban,
            },
            PermissionItem {
                name: t_mark!("Delete messages of others"),
                permission: Permission::Redact,
            },
            PermissionItem {
                name: t_mark!("Pin messages"),
                permission: Permission::State("m.room.pinned_events"),
            },
        ],
    },
    PermissionGroup {
        name: t_mark!("Room profile"),
        items: &[
            PermissionItem {
                name: t_mark!("Change the name"),
                permission: Permission::State("m.room.name"),
            },
            PermissionItem {
                name: t_mark!("Change the picture"),
                permission: Permission::State("m.room.avatar"),
            },
            PermissionItem {
                name: t_mark!("Change the topic"),
                permission: Permission::State("m.room.topic"),
            },
            PermissionItem {
                name: t_mark!("Change the address"),
                permission: Permission::State("m.room.canonical_alias"),
            },
        ],
    },
    PermissionGroup {
        name: t_mark!("Access and privacy"),
        items: &[
            PermissionItem {
                name: t_mark!("Change who can join"),
                permission: Permission::State("m.room.join_rules"),
            },
            PermissionItem {
                name: t_mark!("Change who can read the history"),
                permission: Permission::State("m.room.history_visibility"),
            },
            PermissionItem {
                name: t_mark!("Turn on encryption"),
                permission: Permission::State("m.room.encryption"),
            },
            PermissionItem {
                name: t_mark!("Change how long messages are kept"),
                permission: Permission::State("m.room.retention"),
            },
            PermissionItem {
                name: t_mark!("Allow and block servers"),
                permission: Permission::State("m.room.server_acl"),
            },
        ],
    },
    PermissionGroup {
        name: t_mark!("Administration"),
        items: &[
            PermissionItem {
                name: t_mark!("Change permissions"),
                permission: Permission::State("m.room.power_levels"),
            },
            PermissionItem {
                name: t_mark!("Edit roles"),
                permission: Permission::State(POWER_LEVEL_TAGS_EVENT),
            },
            PermissionItem {
                name: t_mark!("Manage emojis and stickers"),
                permission: Permission::State("im.ponies.room_emotes"),
            },
            PermissionItem {
                name: t_mark!("Manage widgets"),
                permission: Permission::State("im.vector.modular.widgets"),
            },
            PermissionItem {
                name: t_mark!("Upgrade the room"),
                permission: Permission::State("m.room.tombstone"),
            },
            PermissionItem {
                name: t_mark!("Change other settings"),
                permission: Permission::OtherSettings,
            },
        ],
    },
];

/// The rows of a space.
const SPACE_GROUPS: &[PermissionGroup] = &[
    PermissionGroup {
        name: t_mark!("Members"),
        items: &[
            PermissionItem {
                name: t_mark!("Invite people"),
                permission: Permission::Invite,
            },
            PermissionItem {
                name: t_mark!("Remove people"),
                permission: Permission::Kick,
            },
            PermissionItem {
                name: t_mark!("Ban people"),
                permission: Permission::Ban,
            },
        ],
    },
    PermissionGroup {
        name: t_mark!("Space profile"),
        items: &[
            PermissionItem {
                name: t_mark!("Add and remove rooms"),
                permission: Permission::State("m.space.child"),
            },
            PermissionItem {
                name: t_mark!("Change the name"),
                permission: Permission::State("m.room.name"),
            },
            PermissionItem {
                name: t_mark!("Change the picture"),
                permission: Permission::State("m.room.avatar"),
            },
            PermissionItem {
                name: t_mark!("Change the topic"),
                permission: Permission::State("m.room.topic"),
            },
            PermissionItem {
                name: t_mark!("Change the address"),
                permission: Permission::State("m.room.canonical_alias"),
            },
        ],
    },
    PermissionGroup {
        name: t_mark!("Administration"),
        items: &[
            PermissionItem {
                name: t_mark!("Change who can join"),
                permission: Permission::State("m.room.join_rules"),
            },
            PermissionItem {
                name: t_mark!("Change permissions"),
                permission: Permission::State("m.room.power_levels"),
            },
            PermissionItem {
                name: t_mark!("Edit roles"),
                permission: Permission::State(POWER_LEVEL_TAGS_EVENT),
            },
            PermissionItem {
                name: t_mark!("Allow and block servers"),
                permission: Permission::State("m.room.server_acl"),
            },
            PermissionItem {
                name: t_mark!("Manage emojis and stickers"),
                permission: Permission::State("im.ponies.room_emotes"),
            },
            PermissionItem {
                name: t_mark!("Upgrade the space"),
                permission: Permission::State("m.room.tombstone"),
            },
            PermissionItem {
                name: t_mark!("Send messages"),
                permission: Permission::OtherMessages,
            },
            PermissionItem {
                name: t_mark!("Change other settings"),
                permission: Permission::OtherSettings,
            },
        ],
    },
];

pub fn permission_groups(is_space: bool) -> &'static [PermissionGroup] {
    if is_space { SPACE_GROUPS } else { ROOM_GROUPS }
}

/// Changes made on the page and not applied yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingPermissions(BTreeMap<Permission, i64>);

impl PendingPermissions {
    /// Chooses `level` for a permission that is at `current`; choosing what
    /// it is already leaves nothing to apply.
    pub fn set(&mut self, permission: Permission, level: i64, current: i64) {
        if level == current {
            self.0.remove(&permission);
        } else {
            self.0.insert(permission, level);
        }
    }

    pub fn get(&self, permission: Permission) -> Option<i64> {
        self.0.get(&permission).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn changes(&self) -> Vec<(Permission, i64)> {
        self.0
            .iter()
            .map(|(permission, level)| (*permission, *level))
            .collect()
    }

    /// Forgets what the room already has, for example because somebody else
    /// made the same change.
    pub fn drop_applied(&mut self, room: &RoomRoles) {
        self.0
            .retain(|permission, level| room.level(*permission) != *level);
    }
}

/// A role: a power level with a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub level: i64,
    pub tag: PowerTag,
}

/// What is to become of a role, already checked by [`check_new_role`] or
/// [`check_edited_role`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRole {
    pub level: i64,
    pub name: String,
    pub color: Option<String>,
    /// An emoji or the `mxc://` address of a picture.
    pub icon: Option<String>,
}

/// What taking away the name a room gave a level comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleRemoval {
    /// Every room has the role; it goes back to its usual name.
    Reset,
    /// The role is gone.
    Remove,
    /// Somebody has the level, or something needs it: the role would stay,
    /// only without its name.
    InUse,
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
            roles: roles(&levels, &room_tags, own_level),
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

    /// Whether the user may rename the role of `level`: like for a new one,
    /// not above their own.
    pub fn may_edit(&self, level: i64) -> bool {
        self.own_level.is_none_or(|max| level <= max)
    }

    /// Whether the name of `level` can be taken away; `None` if the room gave
    /// it none.
    pub fn removal(&self, level: i64) -> Option<RoleRemoval> {
        self.named.contains(&level).then(|| {
            if BUILT_IN_LEVELS.contains(&level) {
                RoleRemoval::Reset
            } else if used_levels(&self.levels).contains_key(&level) {
                RoleRemoval::InUse
            } else {
                RoleRemoval::Remove
            }
        })
    }

    /// Why the user may not change a permission that is at `current`.
    pub fn locked(&self, current: i64) -> Option<String> {
        let own = self.own_level?;
        (current > own).then(|| {
            diddy_i18n::t!(
                "You need power level {{level}} to change this; yours is {{own}}.",
                level = current,
                own = own
            )
        })
    }

    /// What a permission's picker says for `level`: the role, and that those
    /// above it may too.
    pub fn threshold_label(&self, level: i64) -> String {
        let name = self.tag(level).label();
        match self.roles.first() {
            Some(highest) if level < highest.level => {
                diddy_i18n::t!("{{role}} & Above", role = name)
            }
            _ => name,
        }
    }

    /// Takes over changes the server has accepted, before sync brings them.
    pub fn apply(&mut self, changes: &[(Permission, i64)]) {
        if let Ok(levels) = with_permissions(&self.levels, changes, None) {
            self.levels = levels;
        }
    }
}

/// The most roles the Permissions page lists. Power levels may hold many
/// thousand distinct numbers within the 64 KiB of an event, and each would be
/// a chip and a picker entry.
const MAX_ROLES: usize = 64;

/// How often each level comes up where the specification puts levels: the
/// top-level fields (`ban`, `kick`, `events_default` and the like) and the
/// values of `events`, `notifications` and `users`. Numbers deeper down mean
/// nothing to a server and are not levels.
fn used_levels(content: &Value) -> BTreeMap<i64, usize> {
    let mut out = BTreeMap::new();
    let mut count = |value: &Value| {
        if let Some(level) = value.as_i64() {
            *out.entry(level).or_insert(0) += 1;
        }
    };
    let Value::Object(fields) = content else {
        return out;
    };
    for (key, value) in fields {
        match (key.as_str(), value) {
            ("events" | "notifications" | "users", Value::Object(map)) => {
                map.values().for_each(&mut count);
            }
            _ => count(value),
        }
    }
    out
}

/// The roles of a room, highest first: Admin, Moderator and Member, the
/// user's own level, those the room named, and the other levels its power
/// levels use. At most [`MAX_ROLES`]: the built-in roles and the user's own
/// level always stay, then the named roles (highest first), and the rest of
/// the room goes to the levels used most. A level that is left out still has
/// its label ([`RoomRoles::tag`]) wherever somebody holds it.
fn roles(levels: &Value, room_tags: &BTreeMap<i64, PowerTag>, own: Option<i64>) -> Vec<Role> {
    let mut kept: BTreeSet<i64> = BUILT_IN_LEVELS.into_iter().chain(own).collect();
    let named: Vec<i64> = room_tags.keys().rev().copied().collect();
    for level in named {
        if kept.len() >= MAX_ROLES {
            break;
        }
        kept.insert(level);
    }
    let mut others: Vec<(i64, usize)> = used_levels(levels)
        .into_iter()
        .filter(|(level, _)| !kept.contains(level))
        .collect();
    // Most used first, the higher level on a tie.
    others.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
    let room = MAX_ROLES.saturating_sub(kept.len());
    kept.extend(others.into_iter().take(room).map(|(level, _)| level));
    kept.into_iter()
        .rev()
        .map(|level| Role {
            level,
            tag: power_tag(level, room_tags),
        })
        .collect()
}

/// A role's name as typed, or what is wrong with it.
fn check_role_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(diddy_i18n::t!("Give the role a name.").to_owned());
    }
    if name.chars().count() > MAX_ROLE_NAME {
        return Err(diddy_i18n::t!(
            "A name can have at most {{max}} characters.",
            max = MAX_ROLE_NAME
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(diddy_i18n::t!("A name cannot contain control characters.").to_owned());
    }
    Ok(name.to_owned())
}

/// Checks what was typed into the "New Power Level" form.
pub fn check_new_role(
    room: &RoomRoles,
    name: &str,
    level: &str,
    color: Option<&str>,
    icon: Option<&str>,
) -> Result<NewRole, String> {
    let name = check_role_name(name)?;
    let level: i64 = level
        .trim()
        .parse()
        .ok()
        .filter(|level| (-MAX_LEVEL..=MAX_LEVEL).contains(level))
        .ok_or(diddy_i18n::t!(
            "Enter a whole number as the power, such as 75."
        ))?;
    if room.named.contains(&level) || BUILT_IN_LEVELS.contains(&level) {
        return Err(diddy_i18n::t!(
            "Power {{level}} already is the role {{role}}.",
            level = level,
            role = room.tag(level).label()
        ));
    }
    if let Some(max) = room.own_level
        && level > max
    {
        return Err(diddy_i18n::t!(
            "The power can be at most your own, {{max}}.",
            max = max
        ));
    }
    Ok(NewRole {
        level,
        name,
        color: color.map(str::to_owned),
        icon: icon.map(str::to_owned),
    })
}

/// Checks what was typed into the form of the role of `level`, which was `before` when the form
/// opened. What is as it was then stays as it is in the room by now.
pub fn check_edited_role(
    room: &RoomRoles,
    level: i64,
    before: &PowerTag,
    name: &str,
    color: Option<&str>,
    icon: Option<&str>,
) -> Result<NewRole, String> {
    let name = check_role_name(name)?;
    let role = room.roles.iter().find(|role| role.level == level);
    let now = role.map_or(before, |role| &role.tag);
    // A usual name that stays is written in English, not in the language of whoever only picked
    // another colour.
    let kept = name == before.label().trim() || (now.built_in.is_some() && name == now.label());
    let part = |typed: Option<&str>, before: &Option<String>, now: &Option<String>| {
        if typed == before.as_deref() {
            now.clone()
        } else {
            typed.map(str::to_owned)
        }
    };
    Ok(NewRole {
        level,
        name: if kept { now.name.clone() } else { name },
        color: part(color, &before.color, &now.color),
        icon: part(icon, &before.icon, &now.icon),
    })
}

/// The content of the tags event without the entries of `level`, and what the
/// room knew about it.
fn split_role(tags: &Value, level: i64) -> (Map<String, Value>, Map<String, Value>) {
    let mut content = tags.as_object().cloned().unwrap_or_default();
    let mut tag = Map::new();
    content.retain(|key, value| {
        if key.parse() != Ok(level) {
            return true;
        }
        if let Some(known) = value.as_object() {
            tag = known.clone();
        }
        false
    });
    (content, tag)
}

/// The content of the tags event with `role` added or changed; everything
/// else in it is kept.
pub(crate) fn with_role(tags: &Value, role: &NewRole) -> Value {
    let (mut content, mut tag) = split_role(tags, role.level);
    tag.insert("name".to_owned(), json!(role.name));
    match &role.color {
        Some(color) => tag.insert("color".to_owned(), json!(color)),
        None => tag.remove("color"),
    };
    let (known, icon) = (tag_icon_key(&json!(tag)).map(str::to_owned), &role.icon);
    if known != *icon {
        match icon {
            Some(key) => tag.insert("icon".to_owned(), json!({"key": key})),
            None => tag.remove("icon"),
        };
    }
    content.insert(role.level.to_string(), Value::Object(tag));
    Value::Object(content)
}

/// The content of the tags event without a name for `level`.
pub(crate) fn without_role(tags: &Value, level: i64) -> Value {
    Value::Object(split_role(tags, level).0)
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
    for &(default, level) in changes {
        let old = default.level_in(content);
        if old == level {
            continue;
        }
        for row in ROOM_GROUPS
            .iter()
            .chain(SPACE_GROUPS)
            .flat_map(|group| group.items)
        {
            let permission = row.permission;
            if permission.follows(content, default)
                && !changes.iter().any(|(changed, _)| *changed == permission)
            {
                let parts = match permission {
                    Permission::Calls => call_events().to_vec(),
                    other => vec![other],
                };
                for part in parts {
                    if part.follows(content, default) {
                        part.write(&mut next, old);
                    }
                }
            }
        }
    }
    for &(permission, level) in changes {
        let current = permission.level_in(content);
        if !(-MAX_LEVEL..=MAX_LEVEL).contains(&level) {
            return Err(diddy_i18n::t!("That power level is out of range.").to_owned());
        }
        if let Some(own) = own_level
            && current != level
            && (current > own || level > own)
        {
            let needed = current.max(level);
            return Err(diddy_i18n::t!(
                "You need power level {{level}} for this change; yours is {{own}}.",
                level = needed,
                own = own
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
    fn only_the_levels_of_the_specification_are_roles() {
        let room = room(
            json!({"ban": 60, "custom": {"deep": {"er": 61}}, "notifications": {"room": 40}}),
            Value::Null,
        );
        let levels: Vec<i64> = room.roles.iter().map(|role| role.level).collect();
        assert_eq!(levels, [100, 60, 50, 40, 0]);
    }

    #[test]
    fn a_flood_of_levels_cannot_push_out_roles_that_matter() {
        let mut users = serde_json::Map::new();
        for level in 1000..3000 {
            users.insert(format!("@u{level}:x"), json!(level));
        }
        // Two people share level 7, so it is used more than any flooded one.
        users.insert("@a:x".into(), json!(7));
        users.insert("@b:x".into(), json!(7));
        users.insert(ME.into(), json!(3));
        let tags = json!({"5": {"name": "Helper"}});
        let room = room(json!({"users": users}), tags);
        assert_eq!(room.roles.len(), MAX_ROLES);
        let has = |level| room.roles.iter().any(|role| role.level == level);
        for level in [100, 50, 0, 3, 5, 7] {
            assert!(has(level), "{level}");
        }
        assert!(room.assignable().len() <= MAX_ROLES);
        // A level that was left out keeps its label.
        assert!(!has(1000));
        assert!(room.tag(1000).name.ends_with(" 1000"));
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
        assert!(check_new_role(&room, "Owner", "9000", None, None).is_ok());
    }

    #[test]
    fn a_new_role_needs_a_name_and_a_free_level() {
        let room = room(
            json!({"users": {ME: 100, "@a:x.org": 20}}),
            json!({"30": {"name": "Helper"}}),
        );
        assert_eq!(
            check_new_role(&room, " Bot ", " 75 ", Some("#888888"), Some("🤖")),
            Ok(NewRole {
                level: 75,
                name: "Bot".to_owned(),
                color: Some("#888888".to_owned()),
                icon: Some("🤖".to_owned()),
            })
        );
        // A level that is in use but has no name yet can be named.
        assert!(check_new_role(&room, "Regular", "20", None, None).is_ok());
        assert!(check_new_role(&room, "Quiet", "-1", None, None).is_ok());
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
                check_new_role(&room, name, level, None, None),
                Err(error.to_owned()),
                "{name:?} {level:?}"
            );
        }
        assert!(check_new_role(&room, &"x".repeat(41), "75", None, None).is_err());
    }

    #[test]
    fn adding_a_role_keeps_the_others() {
        let tags = json!({"100": {"name": "Boss", "icon": {"key": "👑"}}});
        let role = NewRole {
            level: 75,
            name: "Bot".to_owned(),
            color: None,
            icon: Some("mxc://x.org/bot".to_owned()),
        };
        assert_eq!(
            with_role(&tags, &role),
            json!({
                "100": {"name": "Boss", "icon": {"key": "👑"}},
                "75": {"name": "Bot", "icon": {"key": "mxc://x.org/bot"}},
            })
        );
        assert_eq!(
            with_role(&Value::Null, &role),
            json!({"75": {"name": "Bot", "icon": {"key": "mxc://x.org/bot"}}})
        );
    }

    #[test]
    fn a_changed_role_keeps_what_we_do_not_know() {
        let tags = json!({
            "75": {"name": "Bot", "color": "#888888", "icon": {"key": "🤖", "z": 2}, "x.y": 1},
            "30": {"name": "Helper"},
        });
        let role = |color: Option<&str>| NewRole {
            level: 75,
            name: "Robot".to_owned(),
            color: color.map(str::to_owned),
            icon: Some("🤖".to_owned()),
        };
        assert_eq!(
            with_role(&tags, &role(None)),
            json!({
                "75": {"name": "Robot", "icon": {"key": "🤖", "z": 2}, "x.y": 1},
                "30": {"name": "Helper"},
            })
        );
        assert_eq!(
            with_role(&tags, &role(Some("#0088ff")))["75"]["color"],
            json!("#0088ff")
        );
        // Another spelling of the level is the same role.
        assert_eq!(
            with_role(&json!({"075": {"name": "Bot"}}), &role(None)),
            json!({"75": {"name": "Robot", "icon": {"key": "🤖"}}})
        );
        // An icon that is taken away or changed.
        let icon = |icon: Option<&str>| {
            let icon = icon.map(str::to_owned);
            with_role(&tags, &NewRole { icon, ..role(None) })["75"]["icon"].clone()
        };
        assert_eq!(icon(None), Value::Null);
        assert_eq!(icon(Some("👑")), json!({"key": "👑"}));
        // One that cannot be shown is not lost to a new colour.
        let strange = json!({"75": {"name": "Bot", "icon": {"key": "x".repeat(300)}}});
        let recoloured = NewRole {
            icon: None,
            ..role(Some("#0088ff"))
        };
        assert_eq!(
            with_role(&strange, &recoloured)["75"]["icon"],
            strange["75"]["icon"]
        );
        assert_eq!(without_role(&tags, 75), json!({"30": {"name": "Helper"}}));
        assert_eq!(without_role(&Value::Null, 75), json!({}));
    }

    #[test]
    fn an_edited_role_only_needs_a_name() {
        let room = room(
            json!({"users": {ME: 100}}),
            json!({"75": {"name": "Bot"}, "50": {"name": "Helper"}}),
        );
        let checked = |level, name: &str| {
            check_edited_role(&room, level, &room.tag(level), name, Some("#f00"), None)
        };
        let role = |level, name: &str| NewRole {
            level,
            name: name.to_owned(),
            color: Some("#f00".to_owned()),
            icon: None,
        };
        assert_eq!(checked(75, " Robot "), Ok(role(75, "Robot")));
        assert_eq!(checked(75, "Bot"), Ok(role(75, "Bot")));
        assert_eq!(checked(100, "Admin"), Ok(role(100, "Admin")));
        assert!(checked(75, " ").is_err());
        assert!(checked(75, &"x".repeat(41)).is_err());
    }

    #[test]
    fn an_edited_role_keeps_what_others_changed_meanwhile() {
        let with = |tags| room(json!({"users": {ME: 100}}), tags);
        let before = with(json!({"75": {"name": "Bot", "color": "#00f"}})).tag(75);
        let now = with(json!({"75": {"name": "Robot", "color": "#0f0", "icon": {"key": "🤖"}}}));
        let checked = |room: &RoomRoles, name: &str, color| {
            let role = check_edited_role(room, 75, &before, name, color, None).unwrap();
            (role.name, role.color, role.icon)
        };
        let role = |name: &str, color: Option<&str>, icon: Option<&str>| {
            let text = |text: &str| text.to_owned();
            (text(name), color.map(text), icon.map(text))
        };
        assert_eq!(
            checked(&now, "Bot", Some("#f00")),
            role("Robot", Some("#f00"), Some("🤖"))
        );
        assert_eq!(
            checked(&now, "Helper", Some("#00f")),
            role("Helper", Some("#0f0"), Some("🤖"))
        );
        assert_eq!(checked(&now, "Bot", None), role("Robot", None, Some("🤖")));
        // Removed meanwhile: it is back as it was, with the change.
        assert_eq!(
            checked(&with(json!({})), "Bot", Some("#f00")),
            role("Bot", Some("#f00"), None)
        );
    }

    #[test]
    fn a_role_in_use_stays_and_a_usual_one_goes_back_to_its_name() {
        let room = room(
            json!({"users": {ME: 60}, "ban": 40}),
            json!({
                "100": {"name": "Boss"},
                "60": {"name": "Me"},
                "55": {"name": "Unused"},
                "50": {"name": "Helper"},
                "40": {"name": "Banner"},
            }),
        );
        for (level, removal) in [
            (100, Some(RoleRemoval::Reset)),
            (60, Some(RoleRemoval::InUse)),
            (55, Some(RoleRemoval::Remove)),
            (50, Some(RoleRemoval::Reset)),
            (40, Some(RoleRemoval::InUse)),
            // Has its usual name already.
            (0, None),
        ] {
            assert_eq!(room.removal(level), removal, "{level}");
        }
        assert!(room.may_edit(60));
        assert!(!room.may_edit(100));
        let founder = RoomRoles::new(json!({}), &Value::Null, vec![ME.to_owned()], ME);
        assert!(founder.may_edit(100));
    }

    #[test]
    fn permissions_fall_back_to_the_specification_and_the_defaults() {
        let empty = json!({});
        let levels = |content: &Value| {
            [
                Permission::UsersDefault,
                Permission::OtherMessages,
                Permission::OtherSettings,
                Permission::Invite,
                Permission::Kick,
                Permission::Ban,
                Permission::Redact,
                Permission::PingRoom,
                Permission::Message("m.room.message"),
                Permission::State("m.room.name"),
            ]
            .map(|permission| permission.level_in(content))
        };
        assert_eq!(levels(&empty), [0, 0, 50, 0, 50, 50, 50, 50, 0, 50]);
        let set = json!({
            "events_default": 10, "state_default": 20,
            "events": {"m.room.name": 30},
        });
        assert_eq!(Permission::Message("m.room.message").level_in(&set), 10);
        assert_eq!(Permission::State("m.room.topic").level_in(&set), 20);
        assert_eq!(Permission::State("m.room.name").level_in(&set), 30);
    }

    #[test]
    fn no_permission_is_listed_twice() {
        for is_space in [false, true] {
            let mut seen = BTreeSet::new();
            for row in permission_groups(is_space)
                .iter()
                .flat_map(|group| group.items)
            {
                assert!(seen.insert(row.permission), "{}", row.name);
            }
            assert!(!seen.contains(&Permission::UsersDefault));
        }
    }

    #[test]
    fn the_usual_roles_have_colours_on_offer() {
        for level in BUILT_IN_LEVELS {
            let color = power_tag(level, &BTreeMap::new()).color.unwrap();
            assert!(ROLE_COLORS.contains(&color.as_str()), "{level}");
        }
        let founder = crate::senders::creator_tag().color.unwrap();
        assert!(ROLE_COLORS.contains(&founder.as_str()));
    }

    #[test]
    fn every_permission_is_written_where_it_is_read() {
        for is_space in [false, true] {
            for row in permission_groups(is_space)
                .iter()
                .flat_map(|group| group.items)
            {
                let next = with_permissions(&json!({}), &[(row.permission, 73)], None).unwrap();
                assert_eq!(row.permission.level_in(&next), 73, "{}", row.name);
            }
        }
    }

    #[test]
    fn a_call_needs_all_of_its_events() {
        let slot = CallEventType::Slot.name();
        let content = json!({"events": {slot: 100}, "state_default": 50});
        assert_eq!(Permission::Calls.level_in(&content), 100);
        let next = with_permissions(&content, &[(Permission::Calls, 0)], None).unwrap();
        for part in call_events() {
            assert_eq!(part.level_in(&next), 0, "{part:?}");
        }
    }

    #[test]
    fn changing_a_default_leaves_the_other_rows_as_they_were() {
        let content = json!({"state_default": 50, "events": {"m.room.name": 20}});
        let next =
            with_permissions(&content, &[(Permission::OtherSettings, 100)], Some(100)).unwrap();
        assert_eq!(Permission::OtherSettings.level_in(&next), 100);
        assert_eq!(Permission::State("m.room.topic").level_in(&next), 50);
        assert_eq!(Permission::State("m.room.name").level_in(&next), 20);
        assert_eq!(Permission::State("m.space.child").level_in(&next), 50);
        // Messages follow the other default, which did not change.
        assert!(next["events"]["m.room.message"].is_null());
        // A row changed in the same go gets its new level, not the old one.
        let both = [
            (Permission::OtherSettings, 100),
            (Permission::State("m.room.topic"), 0),
        ];
        let next = with_permissions(&content, &both, Some(100)).unwrap();
        assert_eq!(Permission::State("m.room.topic").level_in(&next), 0);
    }

    #[test]
    fn pending_changes_hold_only_what_differs() {
        let room = room(json!({"ban": 50, "kick": 50}), Value::Null);
        let mut pending = PendingPermissions::default();
        pending.set(Permission::Ban, 100, 50);
        pending.set(Permission::Kick, 0, 50);
        assert_eq!(
            pending.changes(),
            [(Permission::Kick, 0), (Permission::Ban, 100)]
        );
        // Back to what it was.
        pending.set(Permission::Kick, 50, 50);
        assert_eq!(pending.get(Permission::Kick), None);
        assert!(!pending.is_empty());

        let mut changed = room.clone();
        changed.apply(&pending.changes());
        pending.drop_applied(&room);
        assert!(!pending.is_empty());
        pending.drop_applied(&changed);
        assert!(pending.is_empty());
    }

    #[test]
    fn pickers_say_whether_higher_roles_may_too() {
        let room = room(Value::Null, Value::Null);
        assert_eq!(room.threshold_label(50), "Moderator & Above");
        assert_eq!(room.threshold_label(0), "Member & Above");
        assert_eq!(room.threshold_label(100), "Admin");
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
