//! Text messages with mentions and the `/me` and `/notice` forms.
//!
//! The composer shows a mention as plain text (`@Alice`); this module turns it
//! into a link to the person (a pill in other clients) and fills `m.mentions`
//! so the person is notified. The plain `body` keeps the text as typed.

use std::ops::Range;

use anyhow::{Result, bail};
use matrix_sdk::ruma::events::Mentions;
use matrix_sdk::ruma::events::room::message::{
    FormattedBody, RoomMessageEventContent, TextMessageEventContent,
};
use matrix_sdk::ruma::{OwnedUserId, RoomId, UserId};
use matrix_sdk::{Client, Room};
use serde::Serialize;

use crate::private_reply::{PrivateQuote, with_quote};
use crate::service::{Core, CoreFuture, via_for};

/// A person or room named in a message.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Mention {
    /// The text in the message, e.g. `@Alice` or `#general`.
    pub label: String,
    /// A user ID (`@alice:example.org`), or the ID or address of a room
    /// (`!abc:example.org`), see [`Core::link_rooms`].
    pub target: String,
}

/// The target of the `@room` mention: it notifies everyone instead of linking
/// a person (`m.mentions.room`).
pub const ROOM_MENTION: &str = "@room";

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
    /// A message of another room that this one answers, see
    /// [`crate::private_reply`].
    pub quote: Option<PrivateQuote>,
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
    // The composer asks for spans after each edit, even in drafts with no mentions.
    if sorted.is_empty() {
        return Vec::new();
    }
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

/// The inline image of a custom emoji: `:party:` and the image's `mxc://` URI.
fn emoticon_html(shortcode: &str, mxc: &str) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    format!(
        "<img data-mx-emoticon src=\"{}\" alt=\"{}\" title=\"{}\" height=\"32\" />",
        escape(mxc),
        escape(shortcode),
        escape(shortcode)
    )
}

/// Replaces each mention label in `body` with a Markdown link to its target
/// (or, for a custom emoji, its image).
pub fn link_mentions(body: &str, mentions: &[Mention]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut copied = 0;
    for (at, mention) in find_mentions(body, mentions) {
        // `@room` stays plain text: nobody to link to.
        if mention.target == ROOM_MENTION {
            continue;
        }
        out.push_str(&body[copied..at]);
        // A custom emoji is an image, not a link.
        if mention.target.starts_with("mxc://") {
            out.push_str(&emoticon_html(&mention.label, &mention.target));
            copied = at + mention.label.len();
            continue;
        }
        out.push('[');
        for ch in mention.label.chars() {
            if matches!(ch, '[' | ']' | '\\' | '<' | '&') {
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

/// Turns `||hidden||` into a spoiler span, which Markdown does not know. Code
/// spans stay as they are, and so does a pair with nothing or a line break
/// between the bars.
pub fn spoiler_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(ch) = text[at..].chars().next() {
        let rest = &text[at..];
        if ch == '`' {
            let len = code_len(rest);
            out.push_str(&rest[..len]);
            at += len;
            continue;
        }
        if let Some(after) = rest.strip_prefix("||")
            && let Some(end) = after.find("||")
            && end > 0
            && !after[..end].contains('\n')
            && !after[..end].starts_with('|')
        {
            out.push_str("<span data-mx-spoiler>");
            out.push_str(&after[..end]);
            out.push_str("</span>");
            at += 2 + end + 2;
            continue;
        }
        out.push(ch);
        at += ch.len_utf8();
    }
    out
}

/// The HTML Diddy itself writes into a message, by what opens and closes it:
/// underlined text from the toolbar, and spoilers, which older versions put
/// into the plain text, where an edit finds them.
const OWN_TAGS: [(&str, &str); 2] = [("<u>", "</u>"), ("<span data-mx-spoiler>", "</span>")];

/// What a link in angle brackets can start with. The rest would be dropped by
/// the clients that get it, so it is text.
const LINK_SCHEMES: [&str; 6] = ["https:", "http:", "ftp:", "mailto:", "magnet:", "matrix:"];

/// Whether Markdown would take the `<` or `&` that `text` starts with for HTML:
/// a tag, a comment or an entity. Links in angle brackets are none.
fn starts_html(text: &str) -> bool {
    if let Some(entity) = text.strip_prefix('&') {
        let name = entity.trim_start_matches(|ch: char| ch.is_ascii_alphanumeric() || ch == '#');
        return name.len() < entity.len() && name.starts_with(';');
    }
    let Some(tag) = text.strip_prefix('<') else {
        return false;
    };
    let link = LINK_SCHEMES.iter().any(|scheme| {
        tag.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    let mut words = tag.split(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '/'));
    let address = tag.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        && words.next().is_some_and(|word| word.contains('@'));
    let opens = |ch: char| ch.is_ascii_alphabetic() || matches!(ch, '/' | '!' | '?');
    tag.starts_with(opens) && !link && !address
}

/// Where a `<` or `&` in `body` was typed as text but is HTML to Markdown.
/// Pairs of [`OWN_TAGS`] outside of code are formatting, and what stands in the
/// labels of `mentions` is escaped with them.
fn typed_html(body: &str, mentions: &[Range<usize>]) -> Vec<usize> {
    let mut typed = Vec::new();
    // The own tags still open: where, and what closes them.
    let mut open: Vec<(usize, &str)> = Vec::new();
    let mut code_end = 0;
    let mut at = 0;
    while let Some(ch) = body[at..].chars().next() {
        let rest = &body[at..];
        if let Some(label) = mentions.iter().find(|label| label.start == at) {
            at = label.end;
            continue;
        }
        let in_code = at < code_end;
        match ch {
            '`' if !in_code => {
                code_end = at + code_len(rest);
                at += rest.len() - rest.trim_start_matches('`').len();
                continue;
            }
            // Markdown's own way to write the next character as it is.
            '\\' if !in_code => at += rest[1..].chars().next().map_or(0, char::len_utf8),
            '<' if !in_code => {
                let closes = open.iter().rposition(|(_, close)| rest.starts_with(close));
                if let Some(pair) = closes {
                    typed.retain(|other| *other != open[pair].0);
                    open.truncate(pair);
                } else if starts_html(rest) {
                    typed.push(at);
                    let own = OWN_TAGS.iter().find(|(tag, _)| rest.starts_with(tag));
                    open.extend(own.map(|(_, close)| (at, *close)));
                }
            }
            '<' | '&' if starts_html(rest) => typed.push(at),
            _ => {}
        }
        at += ch.len_utf8();
    }
    typed
}

/// `body` as HTML: Markdown, spoilers, and the mentions as in
/// [`link_mentions`]. HTML that was typed is text, as other clients drop the
/// tags they do not know, words in angle brackets among them. `None` if the
/// plain text says the same.
fn markdown_html(body: &str, mentions: &[Mention]) -> Option<String> {
    // While Markdown is applied, a mark that it takes for punctuation as well
    // stands for each character of HTML that was typed.
    let mut marks = ('\u{2e0e}'..='\u{2e16}').filter(|mark| !body.contains(*mark));
    let (Some(less), Some(and)) = (marks.next(), marks.next()) else {
        return Some(plain_html(body, mentions));
    };
    let mut marked = String::with_capacity(body.len());
    let mut copied = 0;
    for at in typed_html(body, &mention_spans(body, mentions)) {
        marked.push_str(&body[copied..at]);
        marked.push(if body[at..].starts_with('<') {
            less
        } else {
            and
        });
        copied = at + 1;
    }
    marked.push_str(&body[copied..]);
    let html = FormattedBody::markdown(spoiler_markup(&link_mentions(&marked, mentions)))?.body;
    // The address of a link has its characters percent-encoded.
    let in_address = |mark: char| {
        let mut bytes = [0; 4];
        let bytes = mark.encode_utf8(&mut bytes).bytes();
        bytes.map(|byte| format!("%{byte:02X}")).collect::<String>()
    };
    Some(
        html.replace(less, "&lt;")
            .replace(and, "&amp;")
            .replace(&in_address(less), "%3C")
            .replace(&in_address(and), "&amp;"),
    )
}

/// `body` as HTML with each mention label a link to its target (a custom
/// emoji its image, `@room` plain text), and nothing else formatted: for
/// messages sent without Markdown.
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
        if mention.target == ROOM_MENTION {
            continue;
        }
        escape(&body[copied..at], &mut out);
        if mention.target.starts_with("mxc://") {
            out.push_str(&emoticon_html(&mention.label, &mention.target));
            copied = at + mention.label.len();
            continue;
        }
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

/// Where the labels of `mentions` stand in `body`, as byte ranges in order:
/// the stretches the composer shows as pills.
pub fn mention_spans(body: &str, mentions: &[Mention]) -> Vec<std::ops::Range<usize>> {
    find_mentions(body, mentions)
        .into_iter()
        .map(|(at, mention)| at..at + mention.label.len())
        .collect()
}

/// Whether `@room` is still named in `body`.
pub fn mentions_room(body: &str, mentions: &[Mention]) -> bool {
    find_mentions(body, mentions)
        .iter()
        .any(|(_, mention)| mention.target == ROOM_MENTION)
}

/// What `m.mentions` says for `body`: the people named, and the room if `@room` is.
fn mentions_of(body: &str, mentions: &[Mention]) -> Option<Mentions> {
    let users = mentioned_users(body, mentions);
    let room = mentions_room(body, mentions);
    if users.is_empty() && !room {
        return None;
    }
    let mut result = Mentions::with_user_ids(users);
    result.room = room;
    Some(result)
}

/// The HTML to send along with `body`, which is always sent as typed. `None` if
/// that says it all.
fn html_of(body: &str, mentions: &[Mention], plain: bool) -> Option<String> {
    if !plain {
        return markdown_html(body, mentions);
    }
    // Without Markdown only a link to a person or room, or a custom emoji.
    find_mentions(body, mentions)
        .iter()
        .any(|(_, mention)| mention.target != ROOM_MENTION)
        .then(|| plain_html(body, mentions))
}

/// The event content for a text message.
pub(crate) fn text_content(message: Outgoing) -> RoomMessageEventContent {
    let Outgoing {
        body,
        kind,
        mentions,
        plain,
        quote,
    } = message;
    let named = mentions_of(&body, &mentions);
    let html = html_of(&body, &mentions, plain || kind == TextKind::Plain);
    let (body, html) = match quote {
        Some(quote) => {
            let (body, html) = with_quote(&quote, &body, html);
            (body, Some(html))
        }
        None => (body, html),
    };
    let content = match (kind, html) {
        (TextKind::Emote, Some(html)) => RoomMessageEventContent::emote_html(body, html),
        (TextKind::Emote, None) => RoomMessageEventContent::emote_plain(body),
        (TextKind::Notice, Some(html)) => RoomMessageEventContent::notice_html(body, html),
        (TextKind::Notice, None) => RoomMessageEventContent::notice_plain(body),
        (TextKind::Text | TextKind::Plain, Some(html)) => {
            RoomMessageEventContent::text_html(body, html)
        }
        (TextKind::Text | TextKind::Plain, None) => RoomMessageEventContent::text_plain(body),
    };
    match named {
        Some(mentions) => content.add_mentions(mentions),
        None => content,
    }
}

/// Most bytes the content of a message may have: an event takes 65,536, less
/// what the server adds to it.
pub const MAX_CONTENT_BYTES: usize = 61_440;

/// What encryption puts around a content, which it also makes a third longer.
const ENVELOPE_BYTES: usize = 512;

/// What a reply or a thread adds to a message: the IDs of the messages and who
/// wrote the one answered.
const RELATION_BYTES: usize = 512;

/// What the event of a file holds besides its caption: where the file and its
/// thumbnail are, and their keys.
const FILE_BYTES: usize = 2_048;

/// Whether a content of `bytes` fits into one event.
fn fits(bytes: usize, encrypted: bool) -> bool {
    let sent = if encrypted {
        (bytes + ENVELOPE_BYTES) * 4 / 3
    } else {
        bytes
    };
    sent <= MAX_CONTENT_BYTES
}

fn json_bytes(content: &impl Serialize) -> usize {
    serde_json::to_vec(content).map_or(0, |json| json.len())
}

/// Whether `message`, or with `caption` the file it would be the caption of, is
/// more than one event takes. At least as strict as [`check_length`], whatever
/// it comes to answer.
pub fn too_long(message: &Outgoing, encrypted: bool, caption: bool) -> bool {
    // Nothing to render for what cannot fit anyway.
    if message.body.len() > MAX_CONTENT_BYTES {
        return true;
    }
    let around = if caption { FILE_BYTES } else { RELATION_BYTES };
    !fits(
        json_bytes(&text_content(message.clone())) + around,
        encrypted,
    )
}

/// Refuses, before it is queued, what no homeserver takes: the send queue stops
/// at such a message, and every later one of the room waits behind it. `copies`:
/// how often the event holds `content`, which is twice for an edit.
pub(crate) fn check_length(content: &impl Serialize, copies: usize, room: &Room) -> Result<()> {
    let encrypted = room.encryption_state().is_encrypted();
    if !fits(json_bytes(content) * copies, encrypted) {
        bail!(diddy_i18n::t!(
            "The message is larger than your homeserver accepts."
        ));
    }
    Ok(())
}

/// The caption of an attachment, with the people named in it. `plain` as in
/// [`Outgoing::plain`].
pub(crate) fn caption_content(
    caption: String,
    mentions: &[Mention],
    plain: bool,
) -> (TextMessageEventContent, Option<Mentions>) {
    let named = mentions_of(&caption, mentions);
    let content = match html_of(&caption, mentions, plain) {
        Some(html) => TextMessageEventContent::html(caption, html),
        None => TextMessageEventContent::plain(caption),
    };
    (content, named)
}

/// Whether the address of a room can stand in a link as it is. Other clients,
/// the old Diddy among them, know a mention of a room only by a `#` that is not
/// percent-encoded, and not all of them decode the rest.
fn is_plain_address(alias: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"#:._-=+".contains(&byte);
    alias.bytes().all(plain)
}

/// The ID of a room with the servers that others can join it through.
fn with_servers(id: &RoomId, via: &[String]) -> String {
    let mut target = id.to_string();
    for (ix, server) in via.iter().enumerate() {
        target.push_str(if ix == 0 { "?via=" } else { "&via=" });
        target.push_str(server);
    }
    target
}

/// What a link to `room` names it by: its address, else its ID with servers. An
/// ID alone tells the server of someone who is not in the room nothing.
async fn room_target(client: &Client, room: &Room) -> String {
    if let Some(alias) = room.canonical_alias()
        && is_plain_address(alias.as_str())
    {
        return alias.to_string();
    }
    with_servers(room.room_id(), &via_for(client, room.room_id()).await)
}

async fn link_known_rooms(client: &Client, mentions: &mut [Mention]) {
    for mention in mentions {
        if let Ok(id) = RoomId::parse(mention.target.as_str())
            && let Some(room) = client.get_room(&id)
        {
            mention.target = room_target(client, &room).await;
        }
    }
}

impl Core {
    /// Has the rooms among `mentions` linked so that people on other servers
    /// can join them. To be called for everything that is sent with mentions.
    pub(crate) async fn link_rooms(&self, mentions: &mut [Mention]) {
        if let Ok(client) = self.client().await {
            link_known_rooms(&client, mentions).await;
        }
    }

    /// Sends `message` with the people and rooms it names linked. Shows as a
    /// local echo.
    pub fn send_message(&self, room_id: String, mut message: Outgoing) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            core.link_rooms(&mut message.mentions).await;
            core.send_content(&room_id, text_content(message)).await
        })
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::events::room::message::MessageType;

    use super::*;

    /// The HTML of a message with Markdown on; its plain text is as typed.
    fn html(body: &str, mentions: &[Mention]) -> Option<String> {
        let content = text_content(Outgoing {
            body: body.into(),
            mentions: mentions.to_vec(),
            ..Outgoing::default()
        });
        let MessageType::Text(text) = content.msgtype else {
            panic!("not text");
        };
        assert_eq!(text.body, body);
        text.formatted.map(|formatted| formatted.body)
    }

    fn mention(label: &str, target: &str) -> Mention {
        Mention {
            label: label.into(),
            target: target.into(),
        }
    }

    #[test]
    fn a_content_fits_up_to_the_limit_of_its_event() {
        assert!(fits(MAX_CONTENT_BYTES, false));
        assert!(!fits(MAX_CONTENT_BYTES + 1, false));
        // Encrypted it grows by a third.
        let most = MAX_CONTENT_BYTES * 3 / 4 - ENVELOPE_BYTES;
        assert!(fits(most, true));
        assert!(!fits(most + 1, true));
    }

    #[test]
    fn a_message_is_measured_as_it_is_sent() {
        let message = |body: String, plain| Outgoing {
            body,
            plain,
            ..Outgoing::default()
        };
        let long = |body: &str, times, plain, encrypted| {
            too_long(&message(body.repeat(times), plain), encrypted, false)
        };
        assert!(!long("hi", 1, false, true));
        // Only encryption makes this too long.
        assert!(!long("a", 50_000, true, false));
        assert!(long("a", 50_000, true, true));
        // Markdown sends the text twice, with its tags.
        assert!(!long("**bold** ", 4_000, true, false));
        assert!(long("**bold** ", 4_000, false, false));
        // JSON writes a quotation mark and a line break as two bytes each.
        assert!(!long("a", 32_000, true, false));
        assert!(long("\"\n", 16_000, true, false));
        // Bytes count, not letters.
        assert!(!long("😀", 12_000, true, false));
        assert!(long("😀", 12_000, true, true));
        assert!(long("😀", 16_000, true, false));
        // A file takes more room beside its caption than a reply beside a text.
        let close = message("a".repeat(59_900), true);
        assert!(!too_long(&close, false, false));
        assert!(too_long(&close, false, true));
    }

    #[test]
    fn every_kind_of_text_carries_the_quote_of_a_private_reply() {
        let quote = PrivateQuote {
            room_id: "!r:x".into(),
            event_id: "$e".into(),
            sender_id: "@a:x".into(),
            sender: "Anna".into(),
            snippet: "their words".into(),
            via: Vec::new(),
        };
        for kind in [
            TextKind::Text,
            TextKind::Plain,
            TextKind::Emote,
            TextKind::Notice,
        ] {
            let content = text_content(Outgoing {
                body: "**mine**".into(),
                kind,
                quote: Some(quote.clone()),
                ..Outgoing::default()
            });
            let content = serde_json::to_value(content).unwrap();
            let body = content["body"].as_str().unwrap();
            assert_eq!(body, "> <@a:x> their words\n\n**mine**");
            let html = content["formatted_body"].as_str().unwrap();
            assert!(html.starts_with("<blockquote><a href=\"https://matrix.to/#/!r:x/$e\">"));
            let own = if kind == TextKind::Plain {
                "</blockquote>**mine**"
            } else {
                "</blockquote><strong>mine</strong>"
            };
            assert!(html.contains(own), "{html}");
            assert!(content.get("m.mentions").is_none());
        }
    }

    #[test]
    fn an_address_is_linked_only_if_every_client_can_read_it() {
        assert!(is_plain_address("#rust-lang.dev:example.org:8448"));
        for alias in ["#café:x.org", "#a b:x.org", "#a)b:x.org", "#a?b:x.org"] {
            assert!(!is_plain_address(alias), "{alias}");
        }
    }

    /// Someone on another server can only join a room by its address, or by its
    /// ID and a server that knows it.
    #[tokio::test]
    async fn a_mentioned_room_can_be_joined_from_other_servers() {
        use matrix_sdk::config::SyncSettings;
        use matrix_sdk::test_utils::mocks::MatrixMockServer;
        use serde_json::json;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let state = |kind: &str, key: &str, content: serde_json::Value| {
            json!({
                "type": kind,
                "state_key": key,
                "event_id": format!("${kind}{}:example.org", key.replace(['@', ':'], "-")),
                "sender": "@ava:example.org",
                "origin_server_ts": 1,
                "content": content,
            })
        };
        let member = |id: &str| state("m.room.member", id, json!({ "membership": "join" }));
        let alias = |alias: &str| state("m.room.canonical_alias", "", json!({ "alias": alias }));
        let members = [
            member("@ava:example.org"),
            member("@noah:example.org"),
            member("@mia:other.org"),
        ];
        let room = |more: &[serde_json::Value]| {
            let events = [&members[..], more].concat();
            json!({ "state": { "events": events } })
        };
        server
            .mock_sync()
            .ok_json(json!({
                "next_batch": "1",
                "rooms": { "join": {
                    "!named:example.org": room(&[alias("#lounge:example.org")]),
                    "!odd:example.org": room(&[alias("#café:example.org")]),
                    "!plain:example.org": room(&[]),
                } },
            }))
            .mount()
            .await;
        client.sync_once(SyncSettings::default()).await.unwrap();

        let ids = [
            "!named:example.org",
            "!odd:example.org",
            "!plain:example.org",
            "!unknown:example.org",
            "@ava:example.org",
            "#elsewhere:example.org",
        ];
        let mut mentions = ids.map(|id| mention("x", id));
        link_known_rooms(&client, &mut mentions).await;
        assert_eq!(
            mentions.map(|mention| mention.target),
            [
                "#lounge:example.org",
                "!odd:example.org?via=example.org&via=other.org",
                "!plain:example.org?via=example.org&via=other.org",
                "!unknown:example.org",
                "@ava:example.org",
                "#elsewhere:example.org",
            ]
        );
    }

    #[test]
    fn the_servers_of_a_room_stay_in_its_link() {
        let room = mention("#dev", "!d:x.org?via=x.org&via=y.org");
        let html = "<a href=\"https://matrix.to/#/!d:x.org?via=x.org&amp;via=y.org\">#dev</a>";
        for plain in [false, true] {
            let content = text_content(Outgoing {
                body: "see #dev".into(),
                mentions: vec![room.clone()],
                plain,
                ..Outgoing::default()
            });
            let MessageType::Text(text) = content.msgtype else {
                panic!("not a text message");
            };
            let formatted = text.formatted.expect("a link needs HTML").body;
            assert!(formatted.contains(html), "{formatted}");
        }
    }

    #[test]
    fn spans_require_a_nonempty_label() {
        let body = "🙂 `@Al` @Al";
        let empty = mention("", "@empty:x");
        assert!(mention_spans(body, &[]).is_empty());
        assert!(mention_spans(body, std::slice::from_ref(&empty)).is_empty());
        let start = body.rfind('@').unwrap();
        let spans = mention_spans(body, &[empty, mention("@Al", "@al:x")]);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0], start..body.len());
    }

    #[test]
    fn spans_follow_the_labels() {
        let mentions = [mention("@Al", "@al:x"), mention("#dev", "!d:x")];
        assert_eq!(
            mention_spans("hi @Al in #dev, @Alice", &mentions),
            vec![3..6, 10..14]
        );
        assert!(mention_spans("nobody", &mentions).is_empty());
    }

    #[test]
    fn custom_emoji_become_images_and_notify_nobody() {
        let party = mention(":party:", "mxc://example.org/abc");
        let html = link_mentions("go :party: now", std::slice::from_ref(&party));
        assert_eq!(
            html,
            "go <img data-mx-emoticon src=\"mxc://example.org/abc\" alt=\":party:\" title=\":party:\" height=\"32\" /> now"
        );
        assert!(mentioned_users("go :party:", &[party]).is_empty());
    }

    #[test]
    fn at_room_notifies_the_room_and_is_not_linked() {
        let room = mention(ROOM_MENTION, ROOM_MENTION);
        assert_eq!(
            link_mentions("hi @room!", std::slice::from_ref(&room)),
            "hi @room!"
        );
        assert!(mentions_room("hi @room!", std::slice::from_ref(&room)));
        // Deleted from the text: nobody is notified.
        assert!(!mentions_room("hi", std::slice::from_ref(&room)));
        let content = text_content(Outgoing {
            body: "@room hello".into(),
            kind: TextKind::Text,
            mentions: vec![room],
            plain: false,
            quote: None,
        });
        let mentions = content.mentions.expect("m.mentions is set");
        assert!(mentions.room);
        assert!(mentions.user_ids.is_empty());
    }

    #[test]
    fn bars_around_text_make_a_spoiler() {
        assert_eq!(
            spoiler_markup("a ||secret|| b"),
            "a <span data-mx-spoiler>secret</span> b"
        );
        assert_eq!(
            spoiler_markup("||a|| and ||b||")
                .matches("data-mx-spoiler")
                .count(),
            2
        );
        // Not closed, empty, over two lines or inside code: left alone.
        assert_eq!(spoiler_markup("a || b"), "a || b");
        assert_eq!(spoiler_markup("||||"), "||||");
        assert_eq!(spoiler_markup("||a\nb||"), "||a\nb||");
        assert_eq!(spoiler_markup("`||x||`"), "`||x||`");
        assert_eq!(spoiler_markup("```\n||x||\n```"), "```\n||x||\n```");
    }

    #[test]
    fn typed_html_is_text() {
        let html = |body: &str| html(body, &[]);
        // Nothing to format: the plain text says it.
        assert_eq!(html("set <name> to x & y"), None);
        assert_eq!(html("a < b, <3, &amp;"), None);
        for (typed, sent) in [
            ("**set** <name>", "<strong>set</strong> &lt;name&gt;"),
            ("<b>*x*</b>", "&lt;b&gt;<em>x</em>&lt;/b&gt;"),
            ("_a_<b>", "<em>a</em>&lt;b&gt;"),
            ("*x* <!-- y -->", "<em>x</em> &lt;!-- y --&gt;"),
            (
                "*x* &lt;b&gt; &#60;",
                "<em>x</em> &amp;lt;b&amp;gt; &amp;#60;",
            ),
            // Code is as it was.
            ("`<b>&amp;`", "<code>&lt;b&gt;&amp;amp;</code>"),
            ("`<u>x</u>`", "<code>&lt;u&gt;x&lt;/u&gt;</code>"),
            ("```\n<b>\n```", "<pre><code>&lt;b&gt;\n</code></pre>\n"),
            // Not code: Markdown ends it with the paragraph.
            ("` a\n\n<b> `", "<p>` a</p>\n<p>&lt;b&gt; `</p>\n"),
            // Escaped by hand.
            ("\\<b>", "&lt;b&gt;"),
        ] {
            assert_eq!(html(typed).as_deref(), Some(sent), "{typed}");
        }
    }

    #[test]
    fn links_in_angle_brackets_stay_links() {
        let html = |body: &str| html(body, &[]).unwrap();
        assert_eq!(
            html("<https://example.org/?a=1&b=2>"),
            "<a href=\"https://example.org/?a=1&amp;b=2\">https://example.org/?a=1&amp;b=2</a>"
        );
        assert_eq!(
            html("<me@example.org>"),
            "<a href=\"mailto:me@example.org\">me@example.org</a>"
        );
        // Typed HTML in the address and the title of a link.
        assert_eq!(
            html("[a](https://example.org/<b>?x&lt;y \"<i>\")"),
            "<a href=\"https://example.org/%3Cb%3E?x&amp;lt;y\" title=\"&lt;i&gt;\">a</a>"
        );
    }

    #[test]
    fn what_diddy_writes_stays_formatting() {
        let mentions = [mention("@<b>Al</b>", "@al:x"), mention(":p:", "mxc://x/p")];
        let html = |body: &str| html(body, &mentions);
        assert_eq!(
            html("<u>a **b**</u>").unwrap(),
            "<u>a <strong>b</strong></u>"
        );
        assert_eq!(
            html("a ||<b> :p:|| c").unwrap(),
            "a <span data-mx-spoiler>&lt;b&gt; <img data-mx-emoticon src=\"mxc://x/p\" \
             alt=\":p:\" title=\":p:\" height=\"32\" /></span> c"
        );
        assert_eq!(
            html("hi @<b>Al</b>").unwrap(),
            "hi <a href=\"https://matrix.to/#/@al:x\">@&lt;b&gt;Al&lt;/b&gt;</a>"
        );
        // The first is escaped, the second is none the less a mention.
        assert_eq!(
            html("\\@<b>Al</b> @<b>Al</b>")
                .unwrap()
                .matches("matrix.to")
                .count(),
            1
        );
        // An edit of a message whose plain text has the spoiler as HTML.
        assert_eq!(
            html("a <span data-mx-spoiler>b</span>").unwrap(),
            "a <span data-mx-spoiler>b</span>"
        );
        // Half a pair, or a pair around nothing of the kind.
        assert_eq!(html("<u>a"), None);
        assert_eq!(html("a</u> </span>"), None);
        assert_eq!(
            html("<u>a <span data-mx-spoiler>b</u>").unwrap(),
            "<u>a &lt;span data-mx-spoiler&gt;b</u>"
        );
    }

    #[test]
    fn a_spoiler_is_no_html_in_the_plain_text() {
        let secret = "a <span data-mx-spoiler>secret</span> b";
        assert_eq!(html("a ||secret|| b", &[]).unwrap(), secret);
        let (caption, _) = caption_content("a ||secret|| b".into(), &[], false);
        assert_eq!(caption.body, "a ||secret|| b");
        assert_eq!(caption.formatted.unwrap().body, secret);
        let emote = text_content(Outgoing {
            body: "says ||x||".into(),
            kind: TextKind::Emote,
            ..Outgoing::default()
        });
        assert_eq!(emote.body(), "says ||x||");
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
            quote: None,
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
            quote: None,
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
            caption_content("for @Alice".into(), &[mention("@Alice", "@alice:x")], false);
        assert_eq!(caption.body, "for @Alice");
        assert!(caption.formatted.is_some());
        assert_eq!(mentions.unwrap().user_ids.len(), 1);
    }

    #[test]
    fn without_markdown_a_caption_is_sent_as_typed() {
        let (caption, named) = caption_content("a *b* ||c||".into(), &[], true);
        assert_eq!(caption.body, "a *b* ||c||");
        assert!(caption.formatted.is_none());
        assert!(named.is_none());

        let (caption, named) = caption_content(
            "*for* @Alice".into(),
            &[mention("@Alice", "@alice:x")],
            true,
        );
        assert_eq!(caption.body, "*for* @Alice");
        assert_eq!(
            caption.formatted.unwrap().body,
            "*for* <a href=\"https://matrix.to/#/@alice:x\">@Alice</a>"
        );
        assert_eq!(named.unwrap().user_ids.len(), 1);

        // With it, the same caption is formatted.
        let (caption, _) = caption_content("a *b*".into(), &[], false);
        assert_eq!(caption.formatted.unwrap().body, "a <em>b</em>");
    }

    #[test]
    fn without_markdown_custom_emoji_and_at_room_still_work() {
        let mentions = [mention(":p:", "mxc://x/p"), mention("@room", ROOM_MENTION)];
        assert_eq!(
            plain_html("*a* :p: @room", &mentions),
            "*a* <img data-mx-emoticon src=\"mxc://x/p\" alt=\":p:\" title=\":p:\" \
             height=\"32\" /> @room"
        );
        let content = text_content(Outgoing {
            body: "hey @room".into(),
            kind: TextKind::Text,
            mentions: mentions.to_vec(),
            plain: true,
            quote: None,
        });
        assert!(content.mentions.as_ref().is_some_and(|named| named.room));
        let MessageType::Text(text) = &content.msgtype else {
            panic!("not text");
        };
        // `@room` alone needs no HTML.
        assert!(text.formatted.is_none());
    }

    #[test]
    fn without_markdown_only_mentions_are_html() {
        let send = |body: &str, kind, mentions: Vec<Mention>| {
            text_content(Outgoing {
                body: body.into(),
                kind,
                mentions,
                plain: true,
                quote: None,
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
