use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use diddy_i18n::t_mark;
use serde_json::Value;

/// The room state event that names power levels (`in.cinny.room.power_level_tags`).
pub const POWER_LEVEL_TAGS_EVENT: &str = "in.cinny.room.power_level_tags";
/// A bot announces itself with this state event (state key: its Matrix ID).
pub const BOT_EVENT: &str = "dev.diddy.bot";
/// A bot that registered commands counts as a bot too.
pub const BOT_COMMANDS_EVENT: &str = "dev.diddy.commands";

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

fn default_tag(power: i64) -> Option<PowerTag> {
    Some(match power {
        9001 => tag("Goku", "#ff6a00"),
        150 => tag(t_mark!("Manager"), "#ff6a7f"),
        101 => tag(t_mark!("Founder"), "#5b5fe0"),
        100 => tag(t_mark!("Admin"), "#0088ff"),
        50 => tag(t_mark!("Moderator"), "#2fb556"),
        0 => tag(t_mark!("Member"), "#91cfdf"),
        -1 => tag(t_mark!("Muted"), "#888888"),
        _ => return None,
    })
}

const DEFAULT_POWERS: [i64; 7] = [9001, 150, 101, 100, 50, 0, -1];

/// The tag of a room creator (room version 12 on).
pub fn creator_tag() -> PowerTag {
    tag(t_mark!("Founder"), "#5b5fe0")
}

/// A name for a power level nobody named: "Moderator 75" after the next lower
/// default tag, or "Team 75".
fn fallback_tag(power: i64) -> PowerTag {
    let below = DEFAULT_POWERS.iter().find(|p| **p < power);
    let word = below
        .and_then(|p| default_tag(*p))
        .and_then(|tag| tag.built_in)
        .map_or(t_mark!("Team"), |name| name.word);
    PowerTag {
        name: format!("{word} {power}"),
        color: None,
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
            let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
            if name.trim().is_empty() {
                return None;
            }
            let color = value
                .get("color")
                .and_then(Value::as_str)
                .filter(|c| is_hex_color(c))
                .map(str::to_owned);
            let icon = value
                .get("icon")
                .and_then(|icon| icon.get("key"))
                .and_then(Value::as_str)
                .filter(|key| !key.is_empty() && key.len() <= 256)
                .map(str::to_owned);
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

/// The tag of a power level: the room's own, else the default one, else
/// one named after the next lower default ("Moderator 75"). Room creators
/// get [`creator_tag`] instead.
pub fn power_tag(power: i64, room_tags: &BTreeMap<i64, PowerTag>) -> PowerTag {
    room_tags
        .get(&power)
        .cloned()
        .or_else(|| default_tag(power))
        .unwrap_or_else(|| fallback_tag(power))
}

/// Every number in the power levels, at any depth: these are the levels that
/// can come up as somebody's level.
fn used_powers(levels: &Value) -> BTreeSet<i64> {
    fn walk(value: &Value, out: &mut BTreeSet<i64>) {
        match value {
            Value::Number(number) => {
                if let Some(power) = number.as_i64() {
                    out.insert(power);
                }
            }
            Value::Object(map) => map.values().for_each(|value| walk(value, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(levels, &mut out);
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

/// The bots of a room from their state events, given as `(state key, sender,
/// content)`. Only a user can announce themselves (state keys starting with
/// `@` are theirs alone), and a removed announcement (`{}`) is no bot.
pub fn bots(
    bot_events: &[(String, String, Value)],
    command_events: &[(String, String, Value)],
) -> HashSet<String> {
    let own = |(key, sender, content): &(String, String, Value)| {
        (key.starts_with('@') && key == sender && content["v"] == 1).then(|| key.clone())
    };
    bot_events
        .iter()
        .filter_map(own)
        .chain(command_events.iter().filter_map(own))
        .collect()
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

/// The server part of a Matrix ID.
fn server_of(user_id: &str) -> Option<&str> {
    user_id
        .split_once(':')
        .map(|(_, server)| server)
        .filter(|server| !server.is_empty())
}

pub fn via_servers(
    levels: &Value,
    creators: &HashSet<String>,
    creator_sender: Option<&str>,
    members: &[impl AsRef<str>],
) -> Vec<String> {
    let strongest = if creators.is_empty() {
        let default = levels["users_default"].as_i64().unwrap_or(0);
        levels["users"].as_object().and_then(|map| {
            map.iter()
                .filter_map(|(user, level)| Some((user.as_str(), level.as_i64()?)))
                .filter(|(_, level)| *level > default)
                // The highest level; ties go to the first by ID so the order is stable.
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(user, _)| user)
        })
    } else {
        creator_sender
    };
    let mut population: HashMap<&str, usize> = HashMap::new();
    for member in members {
        if let Some(server) = server_of(member.as_ref()) {
            *population.entry(server).or_default() += 1;
        }
    }
    let mut popular: Vec<_> = population.into_iter().collect();
    popular.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut popular: Vec<&str> = popular.into_iter().map(|(server, _)| server).collect();
    popular.truncate(3);
    let Some(first) = strongest.and_then(server_of) else {
        return popular.into_iter().map(str::to_owned).collect();
    };
    popular.retain(|server| *server != first);
    std::iter::once(first)
        .chain(popular.into_iter().take(2))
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
    fn default_tags_name_the_usual_levels() {
        let room = senders(
            json!({"users": {"@a:x.org": 100, "@m:x.org": 50}, "users_default": 0}),
            Value::Null,
        );
        assert_eq!(room.tag_of("@a:x.org").name, "Admin");
        assert_eq!(room.tag_of("@m:x.org").name, "Moderator");
        assert_eq!(room.tag_of("@someone:x.org").name, "Member");
        assert_eq!(room.tag_of("@a:x.org").color.as_deref(), Some("#0088ff"));
    }

    #[test]
    fn unnamed_levels_are_named_after_the_next_lower_default() {
        let room = senders(json!({"users": {"@a:x.org": 75}}), Value::Null);
        assert_eq!(room.tag_of("@a:x.org").name, "Moderator 75");
        let room = senders(json!({"users": {"@a:x.org": -50}}), Value::Null);
        assert_eq!(room.tag_of("@a:x.org").name, "Team -50");
        // A level that is not in the levels at all gets the same fallback.
        assert_eq!(room.tag_of("@b:x.org").name, "Member");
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
    }

    #[test]
    fn power_tags_by_level() {
        let tags = parse_tags(&json!({"100": {"name": "Boss"}}));
        assert_eq!(power_tag(100, &tags).name, "Boss");
        assert_eq!(power_tag(50, &tags).name, "Moderator");
        assert_eq!(power_tag(75, &tags).name, "Moderator 75");
        assert_eq!(power_tag(-5, &tags).name, "Team -5");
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
        assert_eq!(room.tag_of("@c:x.org").name, "Founder");
        // Older rooms have no creators with special power.
        let old = json!({"sender": "@c:x.org", "content": {"room_version": "10"}});
        assert!(creators(&old).is_empty());
    }

    #[test]
    fn only_a_user_can_announce_themselves_as_a_bot() {
        let own = (
            "@bot:x.org".to_owned(),
            "@bot:x.org".to_owned(),
            json!({"v": 1}),
        );
        let forged = (
            "@victim:x.org".to_owned(),
            "@bot:x.org".to_owned(),
            json!({"v": 1}),
        );
        let removed = ("@old:x.org".to_owned(), "@old:x.org".to_owned(), json!({}));
        let found = bots(&[own.clone(), forged, removed.clone()], &[]);
        assert_eq!(found, HashSet::from(["@bot:x.org".to_owned()]));
        // Commands alone make a bot too, a removed list does not.
        let commands = (
            "@cmd:x.org".to_owned(),
            "@cmd:x.org".to_owned(),
            json!({"v": 1}),
        );
        let found = bots(&[], &[commands, removed]);
        assert_eq!(found, HashSet::from(["@cmd:x.org".to_owned()]));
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
