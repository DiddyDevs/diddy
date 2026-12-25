//! What the bots of a room announced: `dev.diddy.bot` says that its sender is
//! a bot, `dev.diddy.commands` lists a bot's commands.
//!
//! Sliding sync brings only the state events the SDK asks for, and these are
//! not among them, so the store never has them (#916). The server is asked for
//! them once per room (`service/bots.rs`); later changes come as events of the
//! timeline. An answer and a change can pass each other on the way: what holds
//! then is decided here, and `spec.rs` checks it in every order.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Duration;

use matrix_sdk::ruma::serde::Raw;
use serde_json::Value;

use crate::bot_commands::{BotCommandList, COMMANDS_EVENT, parse_bot_commands};
use crate::tasks::time::Instant;

/// A bot announces itself with this state event (state key: its Matrix ID).
pub const BOT_EVENT: &str = "dev.diddy.bot";

/// How long the server is left alone after it did not answer.
pub(crate) const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Event type and state key: the room has one event of each.
type Key = (String, String);

/// What is shown of an announcement; the event itself can be large.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Announcement {
    event_id: Option<String>,
    /// The state key is a bot.
    is_bot: bool,
    commands: Option<BotCommandList>,
}

/// What an event changes about the announcements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum News {
    Announced(Key, Announcement),
    /// The event with this ID has lost its content.
    Redacted(String),
}

impl News {
    /// `None` for an event that has nothing to do with bots, which most are.
    pub(crate) fn read<T>(event: &Raw<T>) -> Option<Self> {
        let text = |field: &str| event.get_field::<String>(field).ok().flatten();
        let content = || event.get_field::<Value>("content").ok().flatten();
        let kind = text("type")?;
        match kind.as_str() {
            BOT_EVENT | COMMANDS_EVENT => {
                let key = text("state_key")?;
                let content = content()?;
                let announcement = Announcement {
                    event_id: text("event_id"),
                    is_bot: announces_a_bot(&key, &text("sender")?, &content),
                    commands: (kind == COMMANDS_EVENT)
                        .then(|| parse_bot_commands(&content))
                        .flatten(),
                };
                Some(Self::Announced((kind, key), announcement))
            }
            // In the content from room version 11 on.
            "m.room.redaction" => text("redacts")
                .or_else(|| Some(content()?["redacts"].as_str()?.to_owned()))
                .map(Self::Redacted),
            _ => None,
        }
    }
}

/// Only a user can announce themselves (state keys starting with `@` are
/// theirs alone), and a removed announcement (`{}`) is no bot. A user who
/// registered commands is a bot too.
fn announces_a_bot(key: &str, sender: &str, content: &Value) -> bool {
    key.starts_with('@') && key == sender && content["v"] == 1
}

/// The bots of a room and their commands, as far as they are known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RoomBots(BTreeMap<Key, Announcement>);

impl RoomBots {
    fn set(&mut self, key: Key, announcement: Announcement) {
        if announcement.is_bot || announcement.commands.is_some() {
            self.0.insert(key, announcement);
        } else {
            self.0.remove(&key);
        }
    }

    pub(crate) fn users(&self) -> HashSet<String> {
        self.0
            .iter()
            .filter(|(_, announcement)| announcement.is_bot)
            .map(|((_, user), _)| user.clone())
            .collect()
    }

    pub(crate) fn commands(&self) -> Vec<BotCommandList> {
        self.0
            .values()
            .filter_map(|announcement| announcement.commands.clone())
            .collect()
    }
}

/// The request under way.
#[derive(Clone, Debug)]
struct Asked {
    ticket: u64,
    /// Events redacted since: the answer may still have their content.
    redacted: BTreeSet<String>,
}

/// One room, with what it takes to keep it up to date.
#[derive(Clone, Debug, Default)]
pub(crate) struct Record {
    bots: RoomBots,
    /// What sync brought since the last gap. That is never older than an
    /// answer: if the answer is ahead, sync brings the same a moment later.
    from_sync: BTreeSet<Key>,
    /// The server has answered, and sync has left nothing out since.
    complete: bool,
    asked: Option<Asked>,
    /// The server did not answer; it is not asked again before this.
    paused_until: Option<Instant>,
}

impl Record {
    pub(crate) fn bots(&self) -> &RoomBots {
        &self.bots
    }

    pub(crate) fn is_asking(&self) -> bool {
        self.asked.is_some()
    }

    /// Whether the server should be asked now.
    pub(crate) fn is_wanting(&self, now: Instant) -> bool {
        !self.complete && !self.is_asking() && self.paused_until.is_none_or(|until| until <= now)
    }

    /// Notes that the server is asked, with a number no other request has.
    /// `false` if it should not be.
    pub(crate) fn ask(&mut self, ticket: u64, now: Instant) -> bool {
        let wanting = self.is_wanting(now);
        if wanting {
            self.asked = Some(Asked {
                ticket,
                redacted: BTreeSet::new(),
            });
        }
        wanting
    }

    /// The server's answer to the request `ticket`, `None` if there was none.
    /// Ignored if something was missed since the request.
    pub(crate) fn answer(&mut self, ticket: u64, answer: Option<Vec<News>>, now: Instant) {
        let Some(asked) = self.asked.take_if(|asked| asked.ticket == ticket) else {
            return;
        };
        let Some(events) = answer else {
            self.paused_until = Some(now + RETRY_AFTER);
            return;
        };
        self.bots.0.retain(|key, _| self.from_sync.contains(key));
        for event in events {
            if let News::Announced(key, announcement) = event
                && !self.from_sync.contains(&key)
                && !(announcement.event_id.as_ref()).is_some_and(|id| asked.redacted.contains(id))
            {
                self.bots.set(key, announcement);
            }
        }
        self.complete = true;
        self.paused_until = None;
    }

    /// Sync brought an event.
    pub(crate) fn hear(&mut self, news: News) {
        match news {
            News::Announced(key, announcement) => {
                self.from_sync.insert(key.clone());
                self.bots.set(key, announcement);
            }
            News::Redacted(id) => {
                (self.bots.0).retain(|_, known| known.event_id.as_ref() != Some(&id));
                if let Some(asked) = &mut self.asked {
                    asked.redacted.insert(id);
                }
            }
        }
    }

    /// Sync left events out, or the room was left. What is known stays until
    /// the server is asked again; an answer under way may be older than what
    /// was left out.
    pub(crate) fn miss(&mut self) {
        self.from_sync.clear();
        self.complete = false;
        self.asked = None;
        self.paused_until = None;
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn news(event: Value) -> Option<News> {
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

    fn record(events: impl IntoIterator<Item = Value>) -> Record {
        let mut record = Record::default();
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
        assert_eq!(room.bots().users(), HashSet::from([bot.to_owned()]));
        // Commands alone make a bot too, a removed list does not.
        let room = record([
            event(COMMANDS_EVENT, bot, bot, play()),
            event(COMMANDS_EVENT, "@old:x.org", "@old:x.org", json!({})),
        ]);
        assert_eq!(room.bots().users(), HashSet::from([bot.to_owned()]));
        assert_eq!(room.bots().commands().len(), 1);
    }

    #[test]
    fn a_withdrawn_or_redacted_announcement_is_gone() {
        let bot = "@bot:x.org";
        let announced = || event(COMMANDS_EVENT, bot, bot, play());
        let withdrawn = event(COMMANDS_EVENT, bot, bot, json!({}));
        assert_eq!(
            record([announced(), withdrawn]).bots(),
            &RoomBots::default()
        );

        let id = announced()["event_id"].clone();
        // The two places where room versions have the ID.
        for redaction in [
            json!({"type": "m.room.redaction", "redacts": id, "content": {}}),
            json!({"type": "m.room.redaction", "content": {"redacts": id}}),
        ] {
            assert_eq!(
                record([announced(), redaction]).bots(),
                &RoomBots::default()
            );
        }
        let other = json!({"type": "m.room.redaction", "redacts": "$else", "content": {}});
        assert_eq!(record([announced(), other]).bots().users().len(), 1);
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
