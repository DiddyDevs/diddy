//! What the bots of a room announced: `dev.diddy.bot` says that its sender is
//! a bot, `dev.diddy.commands` lists a bot's commands. Sync brings neither by
//! itself (#916), see [`crate::asked_state`].

use std::collections::HashSet;

use serde_json::Value;

use crate::asked_state::{Content, Key, Known};
use crate::bot_commands::{BotCommandList, COMMANDS_EVENT, parse_bot_commands};

/// A bot announces itself with this state event (state key: its Matrix ID).
pub const BOT_EVENT: &str = "dev.diddy.bot";

/// What is shown of an announcement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Announcement {
    /// The state key is a bot.
    is_bot: bool,
    commands: Option<BotCommandList>,
}

impl Content for Announcement {
    const TYPES: &'static [&'static str] = &[BOT_EVENT, COMMANDS_EVENT];

    fn read((kind, key): &Key, sender: &str, content: Value) -> Option<Self> {
        let is_bot = announces_a_bot(key, sender, &content);
        let commands = (kind == COMMANDS_EVENT)
            .then(|| parse_bot_commands(&content))
            .flatten();
        (is_bot || commands.is_some()).then_some(Self { is_bot, commands })
    }
}

/// Only a user can announce themselves (state keys starting with `@` are
/// theirs alone), and a removed announcement (`{}`) is no bot. A user who
/// registered commands is a bot too.
fn announces_a_bot(key: &str, sender: &str, content: &Value) -> bool {
    key.starts_with('@') && key == sender && content["v"] == 1
}

/// The bots of a room and their commands, as far as they are known.
pub(crate) type RoomBots = Known<Announcement>;

impl RoomBots {
    pub(crate) fn users(&self) -> HashSet<String> {
        self.iter()
            .filter(|(_, announcement)| announcement.is_bot)
            .map(|((_, user), _)| user.clone())
            .collect()
    }

    pub(crate) fn commands(&self) -> Vec<BotCommandList> {
        self.iter()
            .filter_map(|(_, announcement)| announcement.commands.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::serde::Raw;
    use serde_json::json;

    use super::*;
    use crate::asked_state::{News, Record};

    fn news(event: Value) -> Option<News<Announcement>> {
        News::read(&Raw::new(&event).unwrap())
    }

    fn event(kind: &str, key: &str, sender: &str, content: Value) -> Value {
        json!({
            "type": kind, "state_key": key, "sender": sender, "content": content,
            "event_id": format!("${kind}{key}"), "origin_server_ts": 1,
        })
    }

    fn play() -> Value {
        json!({"v": 1, "prefix": "!", "commands": [{"name": "play"}]})
    }

    fn record(events: impl IntoIterator<Item = Value>) -> Record<Announcement> {
        let mut record = Record::from(RoomBots::default());
        events
            .into_iter()
            .filter_map(news)
            .for_each(|news| record.hear(news));
        record
    }

    #[test]
    fn only_a_user_can_announce_themselves_as_a_bot() {
        let bot = "@bot:x.org";
        let room = record([
            event(BOT_EVENT, bot, bot, json!({"v": 1})),
            event(BOT_EVENT, "@victim:x.org", bot, json!({"v": 1})),
            event(BOT_EVENT, "plain", bot, json!({"v": 1})),
            event(BOT_EVENT, "@old:x.org", "@old:x.org", json!({})),
            event(BOT_EVENT, "@new:x.org", "@new:x.org", json!({"v": 2})),
        ]);
        assert_eq!(room.known().users(), HashSet::from([bot.to_owned()]));
        // Commands alone make a bot too, a removed list does not.
        let room = record([
            event(COMMANDS_EVENT, bot, bot, play()),
            event(COMMANDS_EVENT, "@old:x.org", "@old:x.org", json!({})),
        ]);
        assert_eq!(room.known().users(), HashSet::from([bot.to_owned()]));
        assert_eq!(room.known().commands().len(), 1);
    }

    #[test]
    fn a_withdrawn_or_redacted_announcement_is_gone() {
        let bot = "@bot:x.org";
        let announced = || event(COMMANDS_EVENT, bot, bot, play());
        let withdrawn = event(COMMANDS_EVENT, bot, bot, json!({}));
        assert_eq!(
            record([announced(), withdrawn]).known(),
            &RoomBots::default()
        );

        let id = announced()["event_id"].clone();
        // The two places where room versions have the ID.
        for redaction in [
            json!({"type": "m.room.redaction", "redacts": id, "content": {}}),
            json!({"type": "m.room.redaction", "content": {"redacts": id}}),
        ] {
            assert_eq!(
                record([announced(), redaction]).known(),
                &RoomBots::default()
            );
        }
        let other = json!({"type": "m.room.redaction", "redacts": "$else", "content": {}});
        assert_eq!(record([announced(), other]).known().users().len(), 1);
    }

    #[test]
    fn other_events_are_no_news() {
        assert_eq!(
            news(json!({"type": "m.room.message", "content": {"body": "!play"}})),
            None
        );
        // Not a state event.
        assert_eq!(
            news(json!({"type": BOT_EVENT, "sender": "@bot:x.org", "content": {"v": 1}})),
            None
        );
        assert_eq!(
            news(json!({"type": "m.room.redaction", "content": {}})),
            None
        );
    }
}
