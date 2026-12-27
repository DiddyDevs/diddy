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
    Some(match power {
        100 => tag(t_mark!("Admin"), "#d9574a"),
        50 => tag(t_mark!("Moderator"), "#23998a"),
        0 => tag(t_mark!("Member"), "#7b879c"),
        _ => return None,
    })
}

/// The levels that can always be chosen, used in the room or not.
const DEFAULT_POWERS: [i64; 3] = [100, 50, 0];

/// The role of a room creator (room version 12 on).
pub fn creator_tag() -> PowerTag {
    tag(t_mark!("Founder"), "#a567d6")
}

/// The role of a level that neither the room nor we name.
fn fallback_tag(power: i64) -> PowerTag {
    // Named after the nearest usual role below it, whose rights it has too.
    let (word, color) = match power {
        101.. => (t_mark!("Admin"), "#d9574a"),
        50.. => (t_mark!("Moderator"), "#23998a"),
        0.. => (t_mark!("Member"), "#7b879c"),
        _ => (t_mark!("Muted"), "#98807a"),
    };
    PowerTag {
        name: format!("{word} {power}"),
        color: Some(color.to_owned()),
        icon: None,
        built_in: Some(BuiltInName {
            word,
            power: Some(power),
        }),
    }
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
    fn collect(value: &Value, out: &mut BTreeSet<i64>) {
        match value {
            Value::Object(map) => map.values().for_each(|value| collect(value, out)),
            Value::Array(list) => list.iter().for_each(|value| collect(value, out)),
            _ => out.extend(value.as_i64()),
        }
    }
    let mut out = BTreeSet::new();
    collect(levels, &mut out);
    out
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
        used.extend(DEFAULT_POWERS);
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

/// How many servers a room link names at most.
const MAX_VIA: usize = 3;

/// The server of a user ID, unless it is a bare IP address: those change
/// hands, so links should not rely on them.
fn routable_server(user_id: &str) -> Option<&str> {
    let (_, server) = user_id.split_once(':')?;
    let is_ip = server.starts_with('[')
        || server
            .split(':')
            .next()
            .is_some_and(|host| host.parse::<std::net::Ipv4Addr>().is_ok());
    (!server.is_empty() && !is_ip).then_some(server)
}

/// The servers to name in a link to a room, best first: that of the most
/// powerful person in it, then those with the most members.
pub fn via_servers(
    levels: &Value,
    creators: &HashSet<String>,
    creator_sender: Option<&str>,
    members: &[impl AsRef<str>],
) -> Vec<String> {
    let mut population: BTreeMap<&str, usize> = BTreeMap::new();
    let mut joined: HashSet<&str> = HashSet::new();
    for member in members {
        let member = member.as_ref();
        joined.insert(member);
        if let Some(server) = routable_server(member) {
            *population.entry(server).or_default() += 1;
        }
    }

    // Somebody who left says nothing about where the room is.
    let creator = creator_sender.filter(|user| !creators.is_empty() && joined.contains(user));
    let users_default = levels["users_default"].as_i64().unwrap_or(0);
    let highest = || {
        levels["users"]
            .as_object()?
            .iter()
            .filter(|(user, _)| joined.contains(user.as_str()))
            .filter_map(|(user, level)| Some((level.as_i64()?, user.as_str())))
            .filter(|(level, _)| *level > users_default)
            // The first in the alphabet among equals.
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)))
            .map(|(_, user)| user)
    };
    let first = creator.or_else(highest).and_then(routable_server);

    let mut by_size: Vec<(&str, usize)> = population.into_iter().collect();
    // Stable: equally large ones stay in the order of their names.
    by_size.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    first
        .into_iter()
        .chain(
            by_size
                .into_iter()
                .map(|(server, _)| server)
                .filter(|server| Some(*server) != first),
        )
        .take(MAX_VIA)
        .map(str::to_owned)
        .collect()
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
    fn unnamed_levels_tell_their_number() {
        let room = senders(json!({}), Value::Null);
        for (power, name) in [
            (150, "Admin 150"),
            (75, "Moderator 75"),
            (1, "Member 1"),
            (-1, "Muted -1"),
        ] {
            let tag = power_tag(power, &BTreeMap::new());
            assert_eq!((tag.name.as_str(), tag.label().as_str()), (name, name));
        }
        // Offered in every room, written down or not.
        let offered: Vec<i64> = room.levels().into_iter().map(|(power, _)| power).collect();
        assert_eq!(offered, [100, 50, 0]);
    }

    #[test]
    fn every_level_in_the_content_is_used() {
        let used = used_powers(&json!({
            "ban": 60,
            "events": {"a": 10},
            "custom": {"deep": [{"er": -5}]},
            "text": "70",
            "broken": 1.5,
        }));
        assert_eq!(used.into_iter().collect::<Vec<_>>(), [-5, 10, 60]);
        assert!(used_powers(&Value::Null).is_empty());
    }

    #[test]
    fn via_servers_skip_addresses_that_may_change_and_people_who_left() {
        let levels = json!({"users": {
            "@gone:left.org": 100,
            "@ip:1.2.3.4": 90,
            "@b:two.org": 50,
            "@a:one.org": 50,
        }});
        let members = [
            "@ip:1.2.3.4",
            "@v6:[::1]:8448",
            "@b:two.org",
            "@a:one.org",
            "@c:two.org",
            "broken",
            "@d:",
        ];
        // The strongest is on an IP address, so there is no first choice.
        assert_eq!(
            via_servers(&levels, &HashSet::new(), None, &members),
            ["two.org", "one.org"]
        );
        let levels = json!({"users": {"@b:two.org": 50, "@a:one.org": 50}});
        assert_eq!(
            via_servers(&levels, &HashSet::new(), None, &members),
            ["one.org", "two.org"]
        );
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
