//! Text messages with mentions and the `/me` and `/notice` forms.
//!
//! The composer shows a mention as plain text (`@Alice`); this module turns it
//! into a link to the person (a pill in other clients) and fills `m.mentions`
//! so the person is notified. The plain `body` keeps the text as typed.

use matrix_sdk::ruma::events::Mentions;
use matrix_sdk::ruma::events::room::message::{
    MessageType, RoomMessageEventContent, TextMessageEventContent,
};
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
    /// Markdown.
    #[default]
    Text,
    /// Text exactly as typed, for `/shrug` and the like.
    Plain,
    /// `/me`: "Alice waves".
    Emote,
    /// `/notice`: a message bots use; clients do not notify for it.
    Notice,
}

/// A message from a composer: what was typed, and who is named in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outgoing {
    pub body: String,
    pub kind: TextKind,
    pub mentions: Vec<Mention>,
    /// Sent as typed, without Markdown (Settings → Chat → Markdown
    /// Formatting off). Mentions are still links.
    pub plain: bool,
}

impl From<String> for Outgoing {
    fn from(body: String) -> Self {
        Self {
            body,
            ..Self::default()
        }
    }
}

/// Where the mention labels stand in `body`, in order. A label followed by a
/// letter or digit is part of a longer word, labels inside backticks are code,
/// and the longer label wins where two overlap (`@Al` and `@Alice`).
fn find_mentions<'a>(body: &str, mentions: &'a [Mention]) -> Vec<(usize, &'a Mention)> {
    let mut sorted: Vec<&Mention> = mentions.iter().filter(|m| !m.label.is_empty()).collect();
    sorted.sort_by_key(|m| std::cmp::Reverse(m.label.len()));
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(ch) = body[at..].chars().next() {
        let rest = &body[at..];
        if ch == '`' {
            at += code_len(rest);
            continue;
        }
        let hit = sorted.iter().find(|mention| {
            rest.strip_prefix(mention.label.as_str())
                .is_some_and(|after| !after.starts_with(char::is_alphanumeric))
        });
        match hit {
            Some(mention) => {
                found.push((at, *mention));
                at += mention.label.len();
            }
            None => at += ch.len_utf8(),
        }
    }
    found
}

/// Bytes of the code span or fenced block `text` starts with; only the
/// backticks if nothing closes them.
fn code_len(text: &str) -> usize {
    let ticks = |text: &str| text.len() - text.trim_start_matches('`').len();
    let open = ticks(text);
    let mut at = open;
    while let Some(next) = text[at..].find('`') {
        at += next;
        let run = ticks(&text[at..]);
        at += run;
        if run == open {
            return at;
        }
    }
    open
}

/// Replaces each mention label in `body` with a Markdown link to its target.
pub fn link_mentions(body: &str, mentions: &[Mention]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut copied = 0;
    for (at, mention) in find_mentions(body, mentions) {
        out.push_str(&body[copied..at]);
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
        copied = at + mention.label.len();
    }
    out.push_str(&body[copied..]);
    out
}

/// `body` as HTML with each mention label a link to its target, and nothing
/// else formatted: for messages sent without Markdown.
pub fn plain_html(body: &str, mentions: &[Mention]) -> String {
    fn escape(text: &str, out: &mut String) {
        for ch in text.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\n' => out.push_str("<br>"),
                _ => out.push(ch),
            }
        }
    }
    let mut out = String::with_capacity(body.len());
    let mut copied = 0;
    for (at, mention) in find_mentions(body, mentions) {
        escape(&body[copied..at], &mut out);
        out.push_str("<a href=\"https://matrix.to/#/");
        escape(&mention.target, &mut out);
        out.push_str("\">");
        escape(&mention.label, &mut out);
        out.push_str("</a>");
        copied = at + mention.label.len();
    }
    escape(&body[copied..], &mut out);
    out
}

/// The users among `mentions` that are still named in `body`.
pub fn mentioned_users(body: &str, mentions: &[Mention]) -> Vec<OwnedUserId> {
    let mut users = Vec::new();
    for (_, mention) in find_mentions(body, mentions) {
        if let Ok(user) = UserId::parse(mention.target.as_str())
            && !users.contains(&user)
        {
            users.push(user);
        }
    }
    users
}

/// The event content for a text message.
pub(crate) fn text_content(message: Outgoing) -> RoomMessageEventContent {
    let Outgoing {
        body,
        kind,
        mentions,
        plain,
    } = message;
    if plain || kind == TextKind::Plain {
        return plain_content(body, kind, &mentions);
    }
    let linked = link_mentions(&body, &mentions);
    let mut content = match kind {
        TextKind::Text => RoomMessageEventContent::text_markdown(linked),
        TextKind::Plain => RoomMessageEventContent::text_plain(body.clone()),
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
    let users = mentioned_users(&body, &mentions);
    if users.is_empty() {
        content
    } else {
        content.add_mentions(Mentions::with_user_ids(users))
    }
}

/// A message sent as typed: HTML only where it names someone.
fn plain_content(body: String, kind: TextKind, mentions: &[Mention]) -> RoomMessageEventContent {
    let users = mentioned_users(&body, mentions);
    let content = if find_mentions(&body, mentions).is_empty() {
        match kind {
            TextKind::Emote => RoomMessageEventContent::emote_plain(body),
            TextKind::Notice => RoomMessageEventContent::notice_plain(body),
            TextKind::Text | TextKind::Plain => RoomMessageEventContent::text_plain(body),
        }
    } else {
        let html = plain_html(&body, mentions);
        match kind {
            TextKind::Emote => RoomMessageEventContent::emote_html(body, html),
            TextKind::Notice => RoomMessageEventContent::notice_html(body, html),
            TextKind::Text | TextKind::Plain => RoomMessageEventContent::text_html(body, html),
        }
    };
    if users.is_empty() {
        content
    } else {
        content.add_mentions(Mentions::with_user_ids(users))
    }
}

/// The caption of an attachment, with the people named in it.
pub(crate) fn caption_content(
    caption: String,
    mentions: &[Mention],
) -> (TextMessageEventContent, Option<Mentions>) {
    let mut content = TextMessageEventContent::markdown(link_mentions(&caption, mentions));
    let users = mentioned_users(&caption, mentions);
    if !mentions.is_empty() {
        content.body = caption;
    }
    let mentions = (!users.is_empty()).then(|| Mentions::with_user_ids(users));
    (content, mentions)
}

impl Core {
    /// Sends `message` with the people and rooms it names linked. Shows as a
    /// local echo.
    pub fn send_message(&self, room_id: String, message: Outgoing) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            core.send_content(&room_id, text_content(message)).await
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
        let content = text_content(Outgoing {
            body: "hi @Alice".into(),
            kind: TextKind::Text,
            mentions: vec![mention("@Alice", "@alice:x")],
            plain: false,
        });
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

    #[test]
    fn lines_lists_and_code_blocks_survive_sending() {
        let html = |body: &str| {
            let content = text_content(body.to_owned().into());
            let MessageType::Text(text) = content.msgtype else {
                panic!("not text");
            };
            assert_eq!(text.body, body);
            text.formatted.map(|formatted| formatted.body)
        };
        // Without Markdown the line break travels in the plain body alone.
        assert_eq!(html("line one\nline two"), None);
        assert!(html("**one**\ntwo").is_some_and(|html| html.contains("<br")));
        assert!(html("- a\n- b").is_some_and(|html| html.contains("<li>b</li>")));
        assert!(html("```\nlet a;\nlet b;\n```").is_some_and(|html| html.contains("<pre>")));
    }

    #[test]
    fn code_and_longer_words_name_nobody() {
        let mentions = [mention("@Al", "@al:x")];
        let body = "@Alice `@Al` ```\n@Al\n``` ` @Al";
        assert_eq!(
            link_mentions(body, &mentions),
            "@Alice `@Al` ```\n@Al\n``` ` [@Al](https://matrix.to/#/@al:x)"
        );
        assert!(mentioned_users("@Alice `@Al`", &mentions).is_empty());
    }

    #[test]
    fn plain_text_is_not_markdown() {
        let content = text_content(Outgoing {
            body: "\u{af}\\_(x)_/\u{af} *hi*".into(),
            kind: TextKind::Plain,
            mentions: Vec::new(),
            plain: false,
        });
        let MessageType::Text(text) = &content.msgtype else {
            panic!("not text");
        };
        assert_eq!(text.body, "\u{af}\\_(x)_/\u{af} *hi*");
        assert!(text.formatted.is_none());
    }

    #[test]
    fn captions_notify_the_people_named() {
        let (caption, mentions) =
            caption_content("for @Alice".into(), &[mention("@Alice", "@alice:x")]);
        assert_eq!(caption.body, "for @Alice");
        assert!(caption.formatted.is_some());
        assert_eq!(mentions.unwrap().user_ids.len(), 1);
    }

    #[test]
    fn without_markdown_only_mentions_are_html() {
        let send = |body: &str, kind, mentions: Vec<Mention>| {
            text_content(Outgoing {
                body: body.into(),
                kind,
                mentions,
                plain: true,
            })
        };
        let content = send("**hi**\n- a", TextKind::Text, Vec::new());
        let MessageType::Text(text) = &content.msgtype else {
            panic!("not text");
        };
        assert_eq!(text.body, "**hi**\n- a");
        assert!(text.formatted.is_none());

        let content = send(
            "<b>@Alice</b> *x*\nok",
            TextKind::Text,
            vec![mention("@Alice", "@alice:x")],
        );
        let MessageType::Text(text) = &content.msgtype else {
            panic!("not text");
        };
        assert_eq!(text.body, "<b>@Alice</b> *x*\nok");
        assert_eq!(
            text.formatted.as_ref().unwrap().body,
            "&lt;b&gt;<a href=\"https://matrix.to/#/@alice:x\">@Alice</a>&lt;/b&gt; *x*<br>ok"
        );
        assert_eq!(content.mentions.unwrap().user_ids.len(), 1);

        let content = send("waves **big**", TextKind::Emote, Vec::new());
        let MessageType::Emote(emote) = &content.msgtype else {
            panic!("not an emote");
        };
        assert_eq!(emote.body, "waves **big**");
        assert!(emote.formatted.is_none());
        assert!(matches!(
            send("_hi_", TextKind::Notice, Vec::new()).msgtype,
            MessageType::Notice(ref n) if n.formatted.is_none()
        ));
    }
}
