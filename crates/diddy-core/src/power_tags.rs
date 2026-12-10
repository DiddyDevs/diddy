//! Power tags, the names a room gives its power levels (the previous client's
//! `in.cinny.room.power_level_tags`, with its defaults), and the bots that
//! announce themselves in a room (`dev.diddy.bot`, `dev.diddy.commands`).
//! Plain parsing over JSON, so the member list, sender names and the profile
//! card can share it.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::membership::CREATOR_POWER;
use crate::profile::safe_color;

/// Room state event with the room's own tags, keyed by power level.
pub const POWER_TAGS_EVENT: &str = "in.cinny.room.power_level_tags";
/// A bot's profile in a room; the state key is the bot's user ID.
pub const BOT_EVENT: &str = "dev.diddy.bot";
/// The commands a bot offers in a room; also marks the sender as a bot.
pub const BOT_COMMANDS_EVENT: &str = "dev.diddy.commands";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerTag {
    pub name: String,
    /// `#rrggbb`.
    pub color: Option<String>,
    /// An MXC URI of an image, or an emoji.
    pub icon: Option<String>,
}

/// A room's own tags by power level. Levels it does not name fall back to
/// [`power_tag`]'s defaults.
pub type PowerTags = BTreeMap<i64, PowerTag>;

/// The previous client's tags for rooms that define none, highest first.
const DEFAULT_TAGS: [(i64, &str, &str); 7] = [
    (9001, "Goku", "#ff6a00"),
    (150, "Manager", "#ff6a7f"),
    (101, "Founder", "#5b5fe0"),
    (100, "Admin", "#0088ff"),
    (50, "Moderator", "#2fb556"),
    (0, "Member", "#91cfdf"),
    (-1, "Muted", "#888888"),
];

/// Room creators (room version 12 on) all share this tag; rooms cannot rename
/// it.
const CREATOR_TAG: (&str, &str) = ("Founder", "#5b5fe0");

fn tag(name: &str, color: &str) -> PowerTag {
    PowerTag {
        name: name.to_owned(),
        color: Some(color.to_owned()),
        icon: None,
    }
}

/// The tag of a power level: the room's own, else the default one, else one
/// made up from the next lower default ("Moderator 75") or "Team -5" below
/// all of them. [`CREATOR_POWER`] gets the creators' tag.
pub fn power_tag(power: i64, room_tags: &PowerTags) -> PowerTag {
    if power == CREATOR_POWER {
        return tag(CREATOR_TAG.0, CREATOR_TAG.1);
    }
    if let Some(own) = room_tags.get(&power) {
        return own.clone();
    }
    if let Some((_, name, color)) = DEFAULT_TAGS.iter().find(|(level, ..)| *level == power) {
        return tag(name, color);
    }
    let name = match DEFAULT_TAGS.iter().find(|(level, ..)| *level < power) {
        Some((_, below, _)) => format!("{below} {power}"),
        None => format!("Team {power}"),
    };
    PowerTag {
        name,
        color: None,
        icon: None,
    }
}

/// The tags in the content of a [`POWER_TAGS_EVENT`]. Entries without a name
/// or with a key that is not a number are left out, so the default applies.
pub fn parse_power_tags(content: &Value) -> PowerTags {
    let Some(entries) = content.as_object() else {
        return PowerTags::new();
    };
    entries
        .iter()
        .filter_map(|(key, value)| {
            let power = key.trim().parse::<i64>().ok()?;
            let name = value.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            let color = value
                .get("color")
                .and_then(Value::as_str)
                .and_then(safe_color);
            let icon = value
                .get("icon")
                .and_then(|icon| icon.get("key"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_owned);
            Some((
                power,
                PowerTag {
                    name: name.to_owned(),
                    color,
                    icon,
                },
            ))
        })
        .collect()
}

/// Whether a [`BOT_EVENT`] or [`BOT_COMMANDS_EVENT`] makes its sender a bot:
/// only users may announce themselves (state key = sender), and a removed
/// announcement (`{}`) no longer counts.
pub fn announces_bot(state_key: &str, sender: &str, content: &Value) -> bool {
    state_key.starts_with('@')
        && state_key == sender
        && content.get("v").and_then(Value::as_f64) == Some(1.)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn default_tags_and_made_up_ones() {
        let none = PowerTags::new();
        let name = |power| power_tag(power, &none).name;
        assert_eq!(name(100), "Admin");
        assert_eq!(name(50), "Moderator");
        assert_eq!(name(0), "Member");
        assert_eq!(name(-1), "Muted");
        assert_eq!(name(9001), "Goku");
        assert_eq!(name(75), "Moderator 75");
        assert_eq!(name(20000), "Goku 20000");
        assert_eq!(name(-5), "Team -5");
        assert_eq!(power_tag(CREATOR_POWER, &none).name, "Founder");
        assert_eq!(
            power_tag(100, &none).color.as_deref(),
            Some("#0088ff"),
            "defaults carry their colour"
        );
    }

    #[test]
    fn room_tags_replace_the_defaults() {
        let tags = parse_power_tags(&json!({
            "100": { "name": "Captain", "color": "#ABC", "icon": { "key": "mxc://x/y" } },
            "50": { "name": "  " },
            "7": { "name": "Crew", "color": "red", "icon": { "key": "⚓" } },
            "abc": { "name": "Nope" },
            "0": "not an object",
        }));
        assert_eq!(tags.len(), 2);
        assert_eq!(
            power_tag(100, &tags),
            PowerTag {
                name: "Captain".into(),
                color: Some("#aabbcc".into()),
                icon: Some("mxc://x/y".into()),
            }
        );
        let crew = power_tag(7, &tags);
        assert_eq!((crew.name.as_str(), crew.color), ("Crew", None));
        assert_eq!(crew.icon.as_deref(), Some("⚓"));
        // A nameless entry keeps the default.
        assert_eq!(power_tag(50, &tags).name, "Moderator");
        // Creators keep theirs.
        assert_eq!(power_tag(CREATOR_POWER, &tags).name, "Founder");
        assert!(parse_power_tags(&json!([1, 2])).is_empty());
    }

    #[test]
    fn bots_announce_themselves() {
        let bot = "@bot:example.org";
        assert!(announces_bot(bot, bot, &json!({ "v": 1, "about": "Hi" })));
        assert!(announces_bot(bot, bot, &json!({ "v": 1.0 })));
        // Removed, another version, or set by somebody else.
        assert!(!announces_bot(bot, bot, &json!({})));
        assert!(!announces_bot(bot, bot, &json!({ "v": 2 })));
        assert!(!announces_bot(
            bot,
            "@admin:example.org",
            &json!({ "v": 1 })
        ));
        assert!(!announces_bot("", "", &json!({ "v": 1 })));
    }
}
