use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use diddy_i18n::t_mark;
use serde_json::Value;

/// The room state event that names power levels (`in.cinny.room.power_level_tags`).
pub const POWER_LEVEL_TAGS_EVENT: &str = "in.cinny.room.power_level_tags";

/// The tag a member gets from their power level, and room creators get
/// [`creator_tag`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerTag {
    pub name: String,
    /// `#rrggbb` or `#rgb`.
    pub color: Option<String>,
    /// An emoji, or an `mxc://` URL of an image.
    pub icon: Option<String>,
    /// Set for the names Diddy gives itself, which are worded when shown;
    /// `None` for a name the room gave.
    pub built_in: Option<BuiltInName>,
}

/// A name Diddy gives a power level. [`PowerTag::name`] keeps it in English.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltInName {
    word: &'static str,
    /// The level in a name like "Moderator 75".
    power: Option<i64>,
}

impl PowerTag {
    /// The name to show: the room's own as written, a built-in one in the
    /// interface language.
    pub fn label(&self) -> String {
        match self.built_in {
            None => self.name.clone(),
            Some(BuiltInName { word, power: None }) => diddy_i18n::text(word).to_owned(),
            Some(BuiltInName {
                word,
                power: Some(power),
            }) => diddy_i18n::t!(
                "{{base}} {{power}}",
                base = diddy_i18n::text(word),
                power = power
            ),
        }
    }
}

fn tag(word: &'static str, color: &str) -> PowerTag {
    PowerTag {
        name: word.to_owned(),
        color: Some(color.to_owned()),
        icon: None,
        built_in: Some(BuiltInName { word, power: None }),
    }
}

/// The built-in role of a power level, if it has one.
fn default_tag(power: i64) -> Option<PowerTag> {
    todo!("cinny-spec: default-roles")
}

// todo!("cinny-spec: default-roles")
const DEFAULT_POWERS: [i64; 0] = [];

/// The role of a room creator (room version 12 on).
pub fn creator_tag() -> PowerTag {
    todo!("cinny-spec: default-roles")
}

/// The role of a level that neither the room nor we name.
fn fallback_tag(power: i64) -> PowerTag {
    todo!("cinny-spec: default-roles")
}

fn is_hex_color(value: &str) -> bool {
    let Some(digits) = value.strip_prefix('#') else {
        return false;
    };
    matches!(digits.len(), 3 | 6) && digits.chars().all(|c| c.is_ascii_hexdigit())
}

/// The icon in the tag `value` of a room, if it can be shown.
pub(crate) fn tag_icon_key(value: &Value) -> Option<&str> {
    value
        .get("icon")
        .and_then(|icon| icon.get("key"))
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty() && key.len() <= 256)
}

/// The room's own tags, `{"100": {"name": "Boss", "color": "#f00", "icon":
/// {"key": "👑"}}}`. Untrusted: names are cut, colours must be hex.
pub fn parse_tags(content: &Value) -> BTreeMap<i64, PowerTag> {
    let Some(map) = content.as_object() else {
        return BTreeMap::new();
    };
    map.iter()
        .filter_map(|(power, value)| {
            let power = power.parse::<i64>().ok()?;
            let name = value.get("name")?.as_str()?;
            let name: String = name
                .chars()
                .filter(|c| !c.is_control() && !crate::visible_text::is_hidden_format(*c))
                .take(40)
                .collect();
            if name.trim().is_empty() {
                return None;
            }
            let color = value
                .get("color")
                .and_then(Value::as_str)
                .filter(|c| is_hex_color(c))
                .map(str::to_owned);
            let icon = tag_icon_key(value).map(str::to_owned);
            Some((
                power,
                PowerTag {
                    name: name.trim().to_owned(),
                    color,
                    icon,
                    built_in: None,
                },
            ))
        })
        .collect()
}

/// The role of a power level: the room's own, else ours. Room creators get
/// [`creator_tag`] instead.
pub fn power_tag(power: i64, room_tags: &BTreeMap<i64, PowerTag>) -> PowerTag {
    room_tags
        .get(&power)
        .cloned()
        .or_else(|| default_tag(power))
        .unwrap_or_else(|| fallback_tag(power))
}

/// The levels that can come up as somebody's level.
fn used_powers(levels: &Value) -> BTreeSet<i64> {
    todo!("cinny-spec: default-roles")
}

/// Whether a room version gives creators unlimited power (version 12 on).
fn creators_supported(room_version: &str) -> bool {
    !matches!(
        room_version,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "10" | "11"
    )
}

/// The creators of a room from its `m.room.create` event.
pub fn creators(create: &Value) -> HashSet<String> {
    let content = &create["content"];
    let version = content["room_version"].as_str().unwrap_or("1");
    let mut out = HashSet::new();
    if !creators_supported(version) {
        return out;
    }
    if let Some(sender) = create["sender"].as_str() {
        out.insert(sender.to_owned());
    }
    if let Some(more) = content["additional_creators"].as_array() {
        out.extend(more.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    out
}

/// What the timeline needs to know about the people in one room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomSenders {
    users: HashMap<String, i64>,
    users_default: i64,
    creators: HashSet<String>,
    tags: BTreeMap<i64, PowerTag>,
    bots: HashSet<String>,
    /// Servers to put after `?via=` in a link to this room, best first.
    pub via: Vec<String>,
    pub direct: bool,
}

impl RoomSenders {
    /// `levels` is the content of `m.room.power_levels`, `tags` that of the
    /// tags event; both may be `Null`.
    pub fn new(
        levels: &Value,
        tags: &Value,
        creators: HashSet<String>,
        bots: HashSet<String>,
        via: Vec<String>,
    ) -> Self {
        let users = levels["users"]
            .as_object()
            .map(|map| {
                map.iter()
                    .filter_map(|(user, level)| Some((user.clone(), level.as_i64()?)))
                    .collect()
            })
            .unwrap_or_default();
        let mut tags = parse_tags(tags);
        // A level that is not written down is the default one, so it has a tag too.
        let mut used = used_powers(levels);
        used.insert(levels["users_default"].as_i64().unwrap_or(0));
        for power in used {
            tags.entry(power)
                .or_insert_with(|| default_tag(power).unwrap_or_else(|| fallback_tag(power)));
        }
        Self {
            users,
            users_default: levels["users_default"].as_i64().unwrap_or(0),
            creators,
            tags,
            bots,
            via,
            direct: false,
        }
    }

    pub fn power_level(&self, user_id: &str) -> i64 {
        self.users
            .get(user_id)
            .copied()
            .unwrap_or(self.users_default)
    }

    /// The tag of a member: the creators' tag, else the one of their level.
    pub fn tag_of(&self, user_id: &str) -> PowerTag {
        if self.creators.contains(user_id) {
            return creator_tag();
        }
        let power = self.power_level(user_id);
        self.tags
            .get(&power)
            .cloned()
            .unwrap_or_else(|| fallback_tag(power))
    }

    /// Whether the member has the level that everybody has.
    pub fn is_ordinary(&self, user_id: &str) -> bool {
        !self.creators.contains(user_id) && self.power_level(user_id) == self.users_default
    }

    /// The levels the room names or uses, highest first, with their tags:
    /// what the power picker of the profile card offers.
    pub fn levels(&self) -> Vec<(i64, PowerTag)> {
        self.tags
            .iter()
            .rev()
            .map(|(power, tag)| (*power, tag.clone()))
            .collect()
    }

    pub fn is_bot(&self, user_id: &str) -> bool {
        self.bots.contains(user_id)
    }
}

/// The servers to name in a link to a room, best first.
pub fn via_servers(
    levels: &Value,
    creators: &HashSet<String>,
    creator_sender: Option<&str>,
    members: &[impl AsRef<str>],
) -> Vec<String> {
    todo!("cinny-spec: via-servers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn senders(levels: Value, tags: Value) -> RoomSenders {
        RoomSenders::new(&levels, &tags, HashSet::new(), HashSet::new(), Vec::new())
    }

    #[test]
    fn levels_list_named_and_used_levels_highest_first() {
        let room = senders(
            json!({"users": {"@a:x.org": 75}, "users_default": 0, "ban": 50}),
            json!({"100": {"name": "Boss"}}),
        );
        let names: Vec<(i64, String)> = room
            .levels()
            .into_iter()
            .map(|(power, tag)| (power, tag.name))
            .collect();
        assert_eq!(
            names,
            [
                (100, "Boss".to_owned()),
                (75, "Moderator 75".to_owned()),
                (50, "Moderator".to_owned()),
                (0, "Member".to_owned()),
            ]
        );
    }

    #[test]
    fn room_tags_win_over_the_defaults() {
        let room = senders(
            json!({"users": {"@a:x.org": 100}}),
            json!({
                "100": {"name": "Boss", "color": "#ff0000", "icon": {"key": "👑"}},
                "50": {"name": "Helper", "color": "red"},
                "x": {"name": "ignored"},
                "7": {"name": "  "},
            }),
        );
        let tag = room.tag_of("@a:x.org");
        assert_eq!(tag.name, "Boss");
        assert_eq!(tag.color.as_deref(), Some("#ff0000"));
        assert_eq!(tag.icon.as_deref(), Some("👑"));
        // A colour that is not hex is dropped, the tag stays.
        let helper = parse_tags(&json!({"50": {"name": "Helper", "color": "red"}}));
        assert_eq!(helper[&50].color, None);
        assert_eq!(parse_tags(&json!({"7": {"name": "  "}})).len(), 0);
        // It would turn the number behind the name around.
        let hidden = parse_tags(&json!({"50": {"name": "\u{202E}Helper"}}));
        assert_eq!(hidden[&50].name, "Helper");
    }

    #[test]
    fn creators_get_the_founder_tag() {
        let create = json!({
            "sender": "@c:x.org",
            "content": {"room_version": "12", "additional_creators": ["@d:x.org"]},
        });
        let found = creators(&create);
        assert!(found.contains("@c:x.org") && found.contains("@d:x.org"));
        let room = RoomSenders::new(
            &Value::Null,
            &Value::Null,
            found,
            HashSet::new(),
            Vec::new(),
        );
        assert_eq!(room.tag_of("@c:x.org"), creator_tag());
        // Older rooms have no creators with special power.
        let old = json!({"sender": "@c:x.org", "content": {"room_version": "10"}});
        assert!(creators(&old).is_empty());
    }

    #[test]
    fn via_servers_count_joined_matrix_ids_without_copying_them() {
        let ids = ["@a:z.org", "@b:a.org", "@c:z.org"]
            .map(|id| matrix_sdk::ruma::UserId::parse(id).unwrap());
        assert_eq!(
            via_servers(&Value::Null, &HashSet::new(), None, &ids),
            ["z.org", "a.org"]
        );
    }

    #[test]
    fn via_servers_put_the_strongest_first_and_cap_at_three() {
        let levels = json!({"users": {"@a:small.org": 100, "@b:big.org": 50}});
        let members: Vec<String> = [
            "@a:small.org",
            "@b:big.org",
            "@c:big.org",
            "@d:mid.org",
            "@e:mid.org",
            "@f:tiny.org",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(
            via_servers(&levels, &HashSet::new(), None, &members),
            ["small.org", "big.org", "mid.org"]
        );
        // Without anyone above the default: the most populated three.
        assert_eq!(
            via_servers(&Value::Null, &HashSet::new(), None, &members),
            ["big.org", "mid.org", "small.org"]
        );
        // A creator wins over the levels.
        let creators = HashSet::from(["@f:tiny.org".to_owned()]);
        assert_eq!(
            via_servers(&levels, &creators, Some("@f:tiny.org"), &members)[0],
            "tiny.org"
        );
    }
}
