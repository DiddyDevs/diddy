//! Text messages with mentions and the `/me` and `/notice` forms.
//!
//! The composer shows a mention as plain text (`@Alice`); this module turns it
//! into a link to the person (a pill in other clients) and fills `m.mentions`
//! so the person is notified. The plain `body` keeps the text as typed.

use matrix_sdk::ruma::events::Mentions;
use matrix_sdk::ruma::events::room::message::{MessageType, RoomMessageEventContent};
use matrix_sdk::ruma::{OwnedUserId, RoomId, UserId};

use crate::service::{Core, CoreFuture};

/// A person or room named in a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    /// The text in the message, e.g. `@Alice` or `#general`.
    pub label: String,
    /// A user ID (`@alice:example.org`) or a room ID (`!abc:example.org`).
    pub target: String,
}

/// How a text message is sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextKind {
    #[default]
    Text,
    /// `/me`: "Alice waves".
    Emote,
    /// `/notice`: a message bots use; clients do not notify for it.
    Notice,
}

/// Replaces each mention label in `body` with a Markdown link to its target.
/// Longer labels win where they overlap (`@Al` inside `@Alice`).
pub fn link_mentions(body: &str, mentions: &[Mention]) -> String {
    let mut sorted: Vec<&Mention> = mentions.iter().filter(|m| !m.label.is_empty()).collect();
    sorted.sort_by_key(|m| std::cmp::Reverse(m.label.len()));
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    'outer: while !rest.is_empty() {
        for mention in &sorted {
            if let Some(after) = rest.strip_prefix(mention.label.as_str()) {
                // A label followed by letters is part of a longer word or name.
                if after.chars().next().is_some_and(char::is_alphanumeric) {
                    continue;
                }
                out.push('[');
                for ch in mention.label.chars() {
                    if matches!(ch, '[' | ']' | '\\') {
                        out.push('\\');
                    }
                    out.push(ch);
                }
                out.push_str("](https://matrix.to/#/");
                out.push_str(&mention.target);
                out.push(')');
                rest = after;
                continue 'outer;
            }
        }
        let ch = rest.chars().next().unwrap_or_default();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// The users among `mentions` that appear in `body` as typed.
pub fn mentioned_users(body: &str, mentions: &[Mention]) -> Vec<OwnedUserId> {
    let mut users = Vec::new();
    for mention in mentions {
        if body.contains(mention.label.as_str())
            && let Ok(user) = UserId::parse(mention.target.as_str())
            && !users.contains(&user)
        {
            users.push(user);
        }
    }
    users
}

/// The event content for a text message.
pub fn text_content(body: String, kind: TextKind, mentions: &[Mention]) -> RoomMessageEventContent {
    let linked = link_mentions(&body, mentions);
    let mut content = match kind {
        TextKind::Text => RoomMessageEventContent::text_markdown(linked),
        TextKind::Emote => RoomMessageEventContent::emote_markdown(linked),
        TextKind::Notice => RoomMessageEventContent::notice_markdown(linked),
    };
    // Other clients show the typed text where they cannot show HTML.
    if !mentions.is_empty() {
        match &mut content.msgtype {
            MessageType::Text(text) => text.body.clone_from(&body),
            MessageType::Emote(text) => text.body.clone_from(&body),
            MessageType::Notice(text) => text.body.clone_from(&body),
            _ => {}
        }
    }
    let users = mentioned_users(&body, mentions);
    if users.is_empty() {
        content
    } else {
        content.add_mentions(Mentions::with_user_ids(users))
    }
}

impl Core {
    /// Sends `body` as Markdown with the people and rooms in `mentions`
    /// linked, as a text, emote (`/me`) or notice. Shows as a local echo.
    pub fn send_message(
        &self,
        room_id: String,
        body: String,
        kind: TextKind,
        mentions: Vec<Mention>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            core.send_content(&room_id, text_content(body, kind, &mentions))
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mention(label: &str, target: &str) -> Mention {
        Mention {
            label: label.into(),
            target: target.into(),
        }
    }

    #[test]
    fn labels_become_links() {
        let linked = link_mentions(
            "hi @Alice and #general!",
            &[
                mention("@Alice", "@alice:example.org"),
                mention("#general", "!room:example.org"),
            ],
        );
        assert_eq!(
            linked,
            "hi [@Alice](https://matrix.to/#/@alice:example.org) and \
             [#general](https://matrix.to/#/!room:example.org)!"
        );
    }

    #[test]
    fn longer_labels_win_and_words_are_not_cut() {
        let mentions = [mention("@Al", "@al:x"), mention("@Alice", "@alice:x")];
        assert_eq!(
            link_mentions("@Alice @Alicex", &mentions),
            "[@Alice](https://matrix.to/#/@alice:x) @Alicex"
        );
    }

    #[test]
    fn brackets_in_labels_are_escaped() {
        let linked = link_mentions("@a]b", &[mention("@a]b", "@u:x")]);
        assert_eq!(linked, "[@a\\]b](https://matrix.to/#/@u:x)");
    }

    #[test]
    fn only_typed_users_are_notified() {
        let mentions = [
            mention("@Alice", "@alice:x"),
            mention("@Bob", "@bob:x"),
            mention("#room", "!r:x"),
        ];
        let users = mentioned_users("hello @Alice #room", &mentions);
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].as_str(), "@alice:x");
    }

    #[test]
    fn text_keeps_the_typed_body() {
        let content = text_content(
            "hi @Alice".into(),
            TextKind::Text,
            &[mention("@Alice", "@alice:x")],
        );
        let MessageType::Text(text) = &content.msgtype else {
            panic!("not text");
        };
        assert_eq!(text.body, "hi @Alice");
        assert!(
            text.formatted
                .as_ref()
                .is_some_and(|f| f.body.contains("matrix.to/#/@alice:x"))
        );
        assert_eq!(content.mentions.unwrap().user_ids.len(), 1);
    }
}
