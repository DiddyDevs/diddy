//! Replies, reactions, edits, deletions and threads: the plain-data side.
//!
//! The DTOs here hang off [`crate::timeline::EventItem`] as
//! [`MessageRelations`]. The decisions that do not need a homeserver (how
//! reactions are grouped and ordered, what a quoted message looks like, who may
//! edit or delete) are small pure functions so they can be unit-tested.

use diddy_i18n::t;
use matrix_sdk::ruma::{EventId, UserId};
use matrix_sdk_ui::timeline::{
    EmbeddedEvent, EventTimelineItem, InReplyToDetails, MsgLikeKind, TimelineDetails,
    TimelineItemContent,
};

use crate::media_message::media_summary;
use crate::timeline::{EventContent, MessageStyle, map_message_type};
use crate::trust::TrustWarning;

/// Longest quoted text shown in a reply preview or thread summary.
pub const SNIPPET_CHARS: usize = 140;

/// Everyone who used one emoji on a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionGroup {
    /// The emoji (or other annotation key) as sent.
    pub key: String,
    pub count: usize,
    /// Whether the signed-in user is one of the senders.
    pub own: bool,
    /// Display names, first reaction first.
    pub senders: Vec<String>,
    /// Matrix IDs of the same people in the same order.
    pub sender_ids: Vec<String>,
    /// Their `mxc://` avatars in the same order, where the member cache has one.
    pub sender_avatars: Vec<Option<String>>,
}

/// One annotation key with the users that sent it, as the SDK stores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawReaction {
    pub key: String,
    /// `(user id, timestamp in ms)`
    pub senders: Vec<(String, u64)>,
}

/// Groups reactions for display. The group that was started first comes first
/// (like Element), so chips do not jump around when counts change; senders
/// inside a group are ordered the same way. Ties keep the input order.
/// `profile_of` gives a user's display name and avatar.
pub fn aggregate_reactions(
    raw: Vec<RawReaction>,
    own_user_id: &str,
    profile_of: impl Fn(&str) -> (String, Option<String>),
) -> Vec<ReactionGroup> {
    let mut groups: Vec<(u64, ReactionGroup)> = raw
        .into_iter()
        .filter(|reaction| !reaction.key.is_empty() && !reaction.senders.is_empty())
        .map(|mut reaction| {
            reaction.senders.sort_by_key(|(_, ts)| *ts);
            let first = reaction.senders[0].1;
            let (senders, sender_avatars) = reaction
                .senders
                .iter()
                .map(|(id, _)| profile_of(id))
                .unzip();
            let group = ReactionGroup {
                own: reaction.senders.iter().any(|(id, _)| id == own_user_id),
                count: reaction.senders.len(),
                senders,
                sender_ids: reaction.senders.iter().map(|(id, _)| id.clone()).collect(),
                sender_avatars,
                key: reaction.key,
            };
            (first, group)
        })
        .collect();
    groups.sort_by_key(|(first, _)| *first);
    groups.into_iter().map(|(_, group)| group).collect()
}

/// The message another message answers, as far as it is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyPreview {
    pub event_id: String,
    pub state: ReplyState,
    /// The room of the original, if it is not this one (a private reply).
    pub elsewhere: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyState {
    /// The original is being fetched.
    Loading,
    /// It could not be fetched (not visible to us, deleted on the server, …).
    Unavailable,
    Ready {
        sender: String,
        /// Matrix ID of the sender, for their colour.
        sender_id: String,
        /// `mxc://` URI of the sender's avatar, if they have one.
        sender_avatar: Option<String>,
        /// Short plain text, see [`quote_snippet`].
        snippet: String,
        /// When the original was sent, for message retention.
        sent_ms: u64,
        /// The original's warning, if it had to be loaded for the quote. One
        /// that is in the timeline has its own there.
        trust: Option<TrustWarning>,
    },
}

impl ReplyPreview {
    /// The quote as shown while messages sent before `expired_before_ms` are
    /// hidden: an expired original is no longer quoted.
    pub fn without_expired(mut self, expired_before_ms: Option<u64>) -> Self {
        if let ReplyState::Ready { sent_ms, .. } = self.state
            && crate::retention::is_expired(sent_ms, expired_before_ms)
        {
            self.state = ReplyState::Unavailable;
        }
        self
    }
}

/// The latest reply of a thread, for its summary line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadReply {
    pub sender: String,
    /// Matrix ID of the sender.
    pub sender_id: String,
    /// `mxc://` URI of the sender's avatar, if they have one.
    pub sender_avatar: Option<String>,
    pub sent_ms: u64,
    pub snippet: String,
}

/// Shown under a message that started a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadSummary {
    /// Replies in the thread, not counting the root.
    pub reply_count: u32,
    /// `None` while it is loading or if the thread has no visible reply. The
    /// SDK does not tell how it was encrypted, so its words are not for
    /// showing: there would be no mark on them.
    pub latest: Option<ThreadReply>,
}

/// Everything about a message that points at other events.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MessageRelations {
    pub reactions: Vec<ReactionGroup>,
    pub in_reply_to: Option<ReplyPreview>,
    /// Set if this message belongs to a thread (it is not the root itself).
    pub thread_root: Option<String>,
    /// Set if this message is the root of a thread.
    pub thread_summary: Option<ThreadSummary>,
    /// The server knows the event, so it can be replied to or reacted to.
    pub can_reply: bool,
    /// Our own plain text message that may be edited.
    pub can_edit: bool,
}

/// What the signed-in user may do in a room, from its power levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RoomPermissions {
    pub can_redact_own: bool,
    pub can_redact_other: bool,
    pub can_send_message: bool,
    /// Many rooms in which only a few may write let everybody react.
    pub can_react: bool,
    /// May vote in a poll.
    pub can_vote: bool,
    /// May send the end of a poll that is theirs to end.
    pub can_end_poll: bool,
    /// May use `@room`: the power level for room notifications.
    pub can_notify_room: bool,
    /// May change `m.room.pinned_events`, so "Pin Message" is offered.
    pub can_pin: bool,
}

/// Whether the delete action is offered: own messages need the permission to
/// redact own events, everyone else's the permission to redact others'.
pub fn can_delete_message(is_own: bool, permissions: RoomPermissions) -> bool {
    if is_own {
        permissions.can_redact_own
    } else {
        permissions.can_redact_other
    }
}

/// Whether `event_id` is among the room's pinned events, which decides
/// between "Pin Message" and "Unpin Message".
pub fn is_pinned(event_id: Option<&str>, pinned: &[String]) -> bool {
    event_id.is_some_and(|id| pinned.iter().any(|pinned| pinned == id))
}

/// The room's pins after pinning (`pin`) or unpinning `event_id`: a new pin
/// goes last, as the newest. `None` if nothing has to change.
pub(crate) fn pins_after_change<T: PartialEq + Clone>(
    pinned: &[T],
    event_id: &T,
    pin: bool,
) -> Option<Vec<T>> {
    let present = pinned.contains(event_id);
    if pin == present {
        return None;
    }
    let mut next: Vec<T> = pinned
        .iter()
        .filter(|id| *id != event_id)
        .cloned()
        .collect();
    if pin {
        next.push(event_id.clone());
    }
    Some(next)
}

/// The kinds of message an edit can replace. Edits are sent as plain text, so
/// emotes would lose their style; media captions and polls are edited
/// elsewhere, if at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Editable {
    Text,
    Other,
}

/// Whether the edit action is offered. Only the sender can edit, and only
/// messages the server has an id for (a local echo has nothing to replace yet).
pub fn can_edit_message(is_own: bool, has_event_id: bool, kind: Editable) -> bool {
    is_own && has_event_id && kind == Editable::Text
}

pub fn report_reason(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        "No reason provided".to_owned()
    } else {
        reason.to_owned()
    }
}

/// One event as "View Source" shows it: the JSON the client works with
/// (decrypted, for an encrypted event) and, for an encrypted event, the event
/// as the server sent it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventSource {
    pub decrypted: String,
    pub original: Option<String>,
}

/// A message and its edits, oldest edit first, for "View Source".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageSource {
    pub main: EventSource,
    pub edits: Vec<EventSource>,
}

pub fn strip_reply_fallback(body: &str) -> &str {
    let is_fallback_start = |line: &str| {
        line.starts_with("> <@")
            || line
                .strip_prefix("> * <@")
                .is_some_and(|rest| rest.contains('>'))
    };
    if !body.lines().next().is_some_and(is_fallback_start) {
        return body;
    }
    let mut rest = body;
    while rest.starts_with('>') {
        match rest.split_once('\n') {
            Some((_, after)) => rest = after,
            None => return "",
        }
    }
    // The fallback is separated from the answer by an empty line.
    rest.strip_prefix('\n').unwrap_or(rest)
}

/// One-line plain text for quoting: fallback removed, whitespace collapsed and
/// cut at `max_chars` with an ellipsis.
pub fn quote_snippet(body: &str, max_chars: usize) -> String {
    let text = strip_reply_fallback(body)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.chars().count() <= max_chars {
        return text;
    }
    let mut cut: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

/// The text that stands for a text message where it is quoted: the plain text
/// of its HTML when the sender sent some, so `Hallo **fett**` typed as
/// Markdown reads "Hallo fett", otherwise its body without a reply fallback.
///
/// Of a private reply only the answer itself counts, not the quote it carries.
pub fn quote_text(body: &str, formatted_html: Option<&str>) -> String {
    let own = crate::private_reply::take_quote(body, formatted_html);
    let (body, formatted_html) = match &own {
        Some((_, body, html)) => (body.as_str(), html.as_deref()),
        None => (body, formatted_html),
    };
    formatted_html
        .map(html_plain_text)
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| strip_reply_fallback(body).to_owned())
}

/// [`quote_text`] for the raw fields of a message's content.
pub(crate) fn raw_quote_text(
    body: &str,
    format: Option<&str>,
    formatted_body: Option<&str>,
) -> String {
    let html = formatted_body.filter(|_| format == Some("org.matrix.custom.html"));
    quote_text(body, html)
}

/// Tags that end a line of text.
const LINE_TAGS: [&str; 19] = [
    "br",
    "p",
    "div",
    "li",
    "ul",
    "ol",
    "tr",
    "table",
    "blockquote",
    "pre",
    "hr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "details",
    "summary",
];

/// Message HTML as plain text: tags dropped, entities decoded, line breaks and
/// blocks as new lines, a space between the cells of a table's row, an image as
/// its alt text (custom emoji), the `<mx-reply>` fallback left out and each
/// spoiler as "[Spoiler]".
fn html_plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    // The element whose content is skipped, and how deep inside it we are.
    let mut hidden: Option<(String, usize)> = None;
    let mut rest = html;
    while !rest.is_empty() {
        let Some(start) = rest.find('<') else {
            if hidden.is_none() {
                out.push_str(&crate::link_preview::decode_entities(rest));
            }
            break;
        };
        if hidden.is_none() {
            out.push_str(&crate::link_preview::decode_entities(&rest[..start]));
        }
        let Some(len) = tag_end(&rest[start + 1..]) else {
            if hidden.is_none() {
                out.push_str(&crate::link_preview::decode_entities(&rest[start..]));
            }
            break;
        };
        let tag = &rest[start + 1..start + 1 + len];
        rest = &rest[start + 1 + len + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if let Some((hidden_name, depth)) = &mut hidden {
            if name == *hidden_name {
                if closing {
                    *depth -= 1;
                } else if !is_self_closing(tag) {
                    *depth += 1;
                }
            }
            if *depth == 0 {
                hidden = None;
            }
            continue;
        }
        if closing {
            if LINE_TAGS.contains(&name.as_str()) {
                out.push('\n');
            }
            continue;
        }
        match name.as_str() {
            "mx-reply" if !is_self_closing(tag) => {
                hidden = Some(("mx-reply".to_owned(), 1));
            }
            "span" if !is_self_closing(tag) && html_attr(tag, "data-mx-spoiler").is_some() => {
                out.push_str("[Spoiler]");
                hidden = Some(("span".to_owned(), 1));
            }
            "img" => {
                if let Some(alt) = html_attr(tag, "alt") {
                    out.push_str(&crate::link_preview::decode_entities(alt));
                }
            }
            // The cells of a table's row stay on one line.
            "td" | "th" if !out.is_empty() && !out.ends_with(char::is_whitespace) => {
                out.push(' ');
            }
            name if LINE_TAGS.contains(&name) => out.push('\n'),
            _ => {}
        }
    }
    out
}

/// Where the start tag ends: the `>` after `text`, skipping quoted attributes.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut after_equals = false;
    for (at, c) in text.char_indices() {
        if let Some(open) = quote {
            if c == open {
                quote = None;
            }
            continue;
        }
        if c == '>' {
            return Some(at);
        }
        if after_equals && matches!(c, '"' | '\'') {
            quote = Some(c);
        } else if c == '=' {
            after_equals = true;
        } else if !c.is_whitespace() {
            after_equals = false;
        }
    }
    None
}

/// Whether a start tag ends itself instead of opening an element.
fn is_self_closing(tag: &str) -> bool {
    tag.trim_end().ends_with('/')
}

/// The value of attribute `name` in the inside of a start tag, `""` for one
/// without a value.
fn html_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let mut i = 0;
    // Skip the tag name.
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'/')
        {
            i += 1;
        }
        let attribute = &tag[start..i];
        let mut probe = i;
        while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
            probe += 1;
        }
        let mut value = "";
        let mut next = probe;
        if probe < bytes.len() && bytes[probe] == b'=' {
            let mut at = probe + 1;
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            if at < bytes.len() && matches!(bytes[at], b'"' | b'\'') {
                let quote = bytes[at];
                at += 1;
                let from = at;
                while at < bytes.len() && bytes[at] != quote {
                    at += 1;
                }
                value = &tag[from..at];
                if at < bytes.len() {
                    at += 1;
                }
                next = at;
            } else {
                let from = at;
                while at < bytes.len() && !bytes[at].is_ascii_whitespace() && bytes[at] != b'/' {
                    at += 1;
                }
                value = &tag[from..at];
                next = at;
            }
        }
        if attribute.eq_ignore_ascii_case(name) {
            return Some(value);
        }
        i = next;
        if i == start {
            i += 1;
        }
    }
    None
}

/// One-line preview of a message, for quotes and threads.
pub(crate) fn content_snippet(content: &TimelineItemContent) -> String {
    match content {
        TimelineItemContent::MsgLike(msg) => match &msg.kind {
            MsgLikeKind::Message(message) => {
                match map_message_type(message.msgtype(), message.is_edited()) {
                    EventContent::Message {
                        body,
                        formatted_html,
                        style,
                        ..
                    } => {
                        let text = quote_text(&body, formatted_html.as_deref());
                        let snippet = quote_snippet(&text, SNIPPET_CHARS);
                        if style == MessageStyle::Emote {
                            format!("* {snippet}")
                        } else {
                            snippet
                        }
                    }
                    EventContent::Media(media) => {
                        quote_snippet(&media_summary(&media), SNIPPET_CHARS)
                    }
                    EventContent::Placeholder(text) => text,
                    EventContent::Location { .. } => t!("Location").to_owned(),
                    EventContent::Unsupported => t!("Unsupported message").to_owned(),
                    _ => String::new(),
                }
            }
            MsgLikeKind::Redacted => t!("Message deleted").to_owned(),
            MsgLikeKind::UnableToDecrypt(_) => t!("Unable to decrypt this message").to_owned(),
            MsgLikeKind::Sticker(_) => t!("Sticker").to_owned(),
            MsgLikeKind::Poll(poll) => {
                quote_snippet(&format!("📊 {}", poll.results().question), SNIPPET_CHARS)
            }
            MsgLikeKind::LiveLocation(_) => t!("Live location").to_owned(),
            MsgLikeKind::Other(_) => t!("Unsupported message").into(),
        },
        _ => String::new(),
    }
}

fn embedded_sender(event: &EmbeddedEvent, name_of: &dyn Fn(&UserId) -> String) -> String {
    match &event.sender_profile {
        TimelineDetails::Ready(profile) => {
            crate::visible_text::clean_name(profile.display_name.as_deref())
                .unwrap_or_else(|| name_of(&event.sender))
        }
        _ => name_of(&event.sender),
    }
}

fn embedded_avatar(
    event: &EmbeddedEvent,
    avatar_of: &dyn Fn(&UserId) -> Option<String>,
) -> Option<String> {
    match &event.sender_profile {
        TimelineDetails::Ready(profile) => profile.avatar_url.as_ref().map(ToString::to_string),
        _ => None,
    }
    .or_else(|| avatar_of(&event.sender))
}

/// The quote of `event`.
pub(crate) fn quoted(
    event: &EmbeddedEvent,
    trust: Option<TrustWarning>,
    name_of: &dyn Fn(&UserId) -> String,
    avatar_of: &dyn Fn(&UserId) -> Option<String>,
) -> ReplyState {
    ReplyState::Ready {
        sender: embedded_sender(event, name_of),
        sender_id: event.sender.to_string(),
        sender_avatar: embedded_avatar(event, avatar_of),
        snippet: content_snippet(&event.content),
        sent_ms: u64::from(event.timestamp.0),
        trust,
    }
}

fn map_reply(
    details: &InReplyToDetails,
    name_of: &dyn Fn(&UserId) -> String,
    avatar_of: &dyn Fn(&UserId) -> Option<String>,
) -> ReplyPreview {
    let state = match &details.event {
        TimelineDetails::Ready(event) => quoted(event, None, name_of, avatar_of),
        TimelineDetails::Unavailable | TimelineDetails::Pending => ReplyState::Loading,
        TimelineDetails::Error(_) => ReplyState::Unavailable,
    };
    ReplyPreview {
        event_id: details.event_id.to_string(),
        state,
        elsewhere: None,
    }
}

/// The message `event` replies to, if its timeline does not have it, so it has
/// to be loaded for the quote (see `quotes`).
pub(crate) fn missing_original(event: &EventTimelineItem) -> Option<&EventId> {
    let TimelineItemContent::MsgLike(msg) = event.content() else {
        return None;
    };
    let reply = msg.in_reply_to.as_ref()?;
    matches!(reply.event, TimelineDetails::Unavailable).then_some(&*reply.event_id)
}

/// Users whose names the relations of `event` need: reaction senders and the
/// authors of quoted messages.
pub(crate) fn related_users(event: &EventTimelineItem) -> Vec<matrix_sdk::ruma::OwnedUserId> {
    let mut users: Vec<_> = event
        .reactions()
        .values()
        .flat_map(|senders| senders.keys().cloned())
        .collect();
    if let TimelineItemContent::MsgLike(msg) = event.content() {
        if let Some(TimelineDetails::Ready(quoted)) = msg.in_reply_to.as_ref().map(|r| &r.event) {
            users.push(quoted.sender.clone());
        }
        if let Some(TimelineDetails::Ready(latest)) =
            msg.thread_summary.as_ref().map(|s| &s.latest_event)
        {
            users.push(latest.sender.clone());
        }
    }
    users
}

/// Collects what the UI needs to render reactions, quotes and threads.
/// `name_of` resolves display names and `avatar_of` avatars from the member
/// cache.
pub(crate) fn map_relations(
    event: &EventTimelineItem,
    own_user_id: &UserId,
    name_of: &dyn Fn(&UserId) -> String,
    avatar_of: &dyn Fn(&UserId) -> Option<String>,
) -> MessageRelations {
    let raw = event
        .reactions()
        .iter()
        .map(|(key, senders)| RawReaction {
            key: key.clone(),
            senders: senders
                .iter()
                .map(|(user, info)| (user.to_string(), u64::from(info.timestamp.0)))
                .collect(),
        })
        .collect();
    let reactions = aggregate_reactions(raw, own_user_id.as_str(), |id| {
        UserId::parse(id).map_or_else(
            |_| (id.to_owned(), None),
            |id| (name_of(&id), avatar_of(&id)),
        )
    });

    let mut relations = MessageRelations {
        reactions,
        can_reply: event.can_be_replied_to(),
        ..MessageRelations::default()
    };

    if let TimelineItemContent::MsgLike(msg) = event.content() {
        relations.in_reply_to = msg
            .in_reply_to
            .as_ref()
            .map(|r| map_reply(r, name_of, avatar_of));
        relations.thread_root = msg.thread_root.as_ref().map(ToString::to_string);
        relations.thread_summary = msg.thread_summary.as_ref().map(|summary| ThreadSummary {
            reply_count: summary.num_replies,
            latest: match &summary.latest_event {
                TimelineDetails::Ready(latest) => Some(ThreadReply {
                    sender: embedded_sender(latest, name_of),
                    sender_id: latest.sender.to_string(),
                    sender_avatar: embedded_avatar(latest, avatar_of),
                    sent_ms: u64::from(latest.timestamp.0),
                    snippet: content_snippet(&latest.content),
                }),
                _ => None,
            },
        });
        let kind = match &msg.kind {
            MsgLikeKind::Message(message) => match map_message_type(message.msgtype(), false) {
                EventContent::Message {
                    style: MessageStyle::Text,
                    ..
                } => Editable::Text,
                _ => Editable::Other,
            },
            _ => Editable::Other,
        };
        relations.can_edit = event.is_editable()
            && can_edit_message(event.is_own(), event.event_id().is_some(), kind);
    }
    relations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinning_adds_the_newest_pin_last() {
        let pinned = ["$a".to_owned(), "$b".to_owned()];
        assert_eq!(
            pins_after_change(&pinned, &"$c".to_owned(), true),
            Some(vec!["$a".to_owned(), "$b".to_owned(), "$c".to_owned()])
        );
        assert_eq!(pins_after_change(&pinned, &"$a".to_owned(), true), None);
    }

    #[test]
    fn unpinning_removes_only_that_pin() {
        let pinned = ["$a".to_owned(), "$b".to_owned(), "$c".to_owned()];
        assert_eq!(
            pins_after_change(&pinned, &"$b".to_owned(), false),
            Some(vec!["$a".to_owned(), "$c".to_owned()])
        );
        assert_eq!(
            pins_after_change(&["$a".to_owned()], &"$a".to_owned(), false),
            Some(Vec::new())
        );
        assert_eq!(pins_after_change(&pinned, &"$x".to_owned(), false), None);
    }

    fn raw(key: &str, senders: &[(&str, u64)]) -> RawReaction {
        RawReaction {
            key: key.into(),
            senders: senders.iter().map(|(id, ts)| ((*id).into(), *ts)).collect(),
        }
    }

    fn upper(id: &str) -> (String, Option<String>) {
        let name = id.trim_start_matches('@').to_uppercase();
        let avatar = (id == "@a").then(|| "mxc://x.org/a".to_owned());
        (name, avatar)
    }

    #[test]
    fn reactions_are_ordered_by_first_use() {
        let groups = aggregate_reactions(
            vec![
                raw("❤️", &[("@a", 30), ("@b", 40), ("@c", 50)]),
                raw("👍", &[("@b", 10)]),
                raw("😂", &[("@a", 20)]),
            ],
            "@x",
            upper,
        );
        let keys: Vec<_> = groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["👍", "😂", "❤️"]);
        assert_eq!(groups[2].count, 3);
    }

    #[test]
    fn reaction_senders_are_ordered_and_named() {
        let groups = aggregate_reactions(vec![raw("👍", &[("@b", 9), ("@a", 3)])], "@x", upper);
        assert_eq!(groups[0].senders, ["A", "B"]);
        assert_eq!(groups[0].sender_ids, ["@a", "@b"]);
        assert_eq!(
            groups[0].sender_avatars,
            [Some("mxc://x.org/a".to_owned()), None]
        );
    }

    #[test]
    fn own_reaction_is_flagged() {
        let groups = aggregate_reactions(
            vec![raw("👍", &[("@me", 1), ("@a", 2)]), raw("🙏", &[("@a", 3)])],
            "@me",
            upper,
        );
        assert!(groups[0].own);
        assert!(!groups[1].own);
    }

    #[test]
    fn equal_timestamps_keep_input_order() {
        let groups = aggregate_reactions(
            vec![raw("a", &[("@a", 1)]), raw("b", &[("@a", 1)])],
            "@x",
            upper,
        );
        assert_eq!(groups[0].key, "a");
        assert_eq!(groups[1].key, "b");
    }

    #[test]
    fn empty_reactions_are_dropped() {
        let groups = aggregate_reactions(vec![raw("", &[("@a", 1)]), raw("👍", &[])], "@x", upper);
        assert!(groups.is_empty());
    }

    #[test]
    fn fallback_is_stripped() {
        let body = "> <@alice:example.org> hello\n> second line\n\nthe answer";
        assert_eq!(strip_reply_fallback(body), "the answer");
        let emote = "> * <@alice:example.org> waves\n\nhi";
        assert_eq!(strip_reply_fallback(emote), "hi");
    }

    #[test]
    fn plain_quotes_are_not_fallbacks() {
        assert_eq!(
            strip_reply_fallback("> a quote\n\nanswer"),
            "> a quote\n\nanswer"
        );
        assert_eq!(strip_reply_fallback("no quote"), "no quote");
        assert_eq!(strip_reply_fallback(""), "");
    }

    #[test]
    fn fallback_without_answer_is_empty() {
        assert_eq!(strip_reply_fallback("> <@a:b> only a quote"), "");
    }

    #[test]
    fn snippet_collapses_and_truncates() {
        assert_eq!(quote_snippet("a\n  b\tc", 20), "a b c");
        assert_eq!(quote_snippet("abcdefghij", 5), "abcd…");
        assert_eq!(quote_snippet("abc", 3), "abc");
        assert_eq!(quote_snippet("> <@a:b> x\n\nreply text", 50), "reply text");
        // Cuts on characters, not bytes.
        assert_eq!(quote_snippet("ééééé", 3), "éé…");
    }

    #[test]
    fn quote_text_renders_markdown_html() {
        assert_eq!(
            quote_text("Hallo **fett**", Some("Hallo <strong>fett</strong>")),
            "Hallo fett"
        );
        assert_eq!(
            quote_snippet(
                &quote_text("x", Some("<p>one</p>\n<ul><li>two</li></ul>")),
                50
            ),
            "one two"
        );
    }

    #[test]
    fn quote_text_keeps_a_summary_apart() {
        let html = "<details><summary>The log</summary>pump on</details>after";
        let quoted = quote_text("fallback", Some(html));
        let lines: Vec<_> = quoted.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(lines, ["The log", "pump on", "after"]);
    }

    #[test]
    fn quote_text_keeps_the_cells_of_a_table_apart() {
        let html = "<table><tr><th>Bed</th><th>Plants</th></tr>\
                    <tr><td>1</td> <td>Beans</td></tr></table>";
        assert_eq!(
            quote_snippet(&quote_text("x", Some(html)), 50),
            "Bed Plants 1 Beans"
        );
    }

    #[test]
    fn quote_text_without_html_uses_the_body() {
        assert_eq!(quote_text("Hallo **fett**", None), "Hallo **fett**");
        assert_eq!(quote_text("> <@a:b> x\n\nanswer", None), "answer");
        // HTML with no text, such as an image without alt text.
        assert_eq!(quote_text("pic", Some("<img src=\"mxc://a/b\">")), "pic");
    }

    #[test]
    fn quote_text_leaves_out_the_quote_of_a_private_reply() {
        let quote = crate::private_reply::PrivateQuote {
            room_id: "!r:x".into(),
            event_id: "$e".into(),
            sender_id: "@a:x".into(),
            sender: "Anna".into(),
            snippet: "their words".into(),
            via: Vec::new(),
        };
        for html in [None, Some("<em>mine</em>".to_owned())] {
            let (body, html) = crate::private_reply::with_quote(&quote, "mine", html);
            assert_eq!(quote_text(&body, Some(&html)), "mine");
        }
    }

    #[test]
    fn quote_text_leaves_out_the_reply_fallback() {
        assert_eq!(
            quote_text(
                "> <@a:b> old\n\nnew one",
                Some("<mx-reply><blockquote>old</blockquote></mx-reply>new <em>one</em>")
            ),
            "new one"
        );
    }

    #[test]
    fn quote_text_decodes_entities_and_breaks() {
        assert_eq!(
            quote_text("", Some("a &amp; b<br/>c &lt;d&gt;")),
            "a & b\nc <d>"
        );
    }

    #[test]
    fn quote_text_hides_spoilers() {
        assert_eq!(
            quote_text(
                "see ||secret|| now",
                Some("see <span data-mx-spoiler>secret <span>x</span></span> now")
            ),
            "see [Spoiler] now"
        );
        assert_eq!(
            quote_text("", Some("<span data-mx-spoiler=\"why\">secret</span>")),
            "[Spoiler]"
        );
    }

    #[test]
    fn quote_text_ignores_attributes_inside_quoted_values() {
        assert_eq!(
            quote_text(
                "fallback",
                Some("<img title=\"some alt here\" alt=\"cat\">")
            ),
            "cat"
        );
        assert_eq!(
            quote_text(
                "fallback",
                Some("<span title=\"x data-mx-spoiler y\" class=\"z\">after</span>")
            ),
            "after"
        );
    }

    #[test]
    fn quote_text_handles_tags_with_markup_in_attributes() {
        assert_eq!(
            quote_text("fallback", Some("<img title=\"a > b\" alt=\"cat\">")),
            "cat"
        );
    }

    #[test]
    fn quote_text_lets_self_closing_tags_keep_their_text() {
        assert_eq!(
            quote_text("", Some("<span data-mx-spoiler/>after")),
            "after"
        );
        assert_eq!(quote_text("", Some("<mx-reply/>after")), "after");
    }

    #[test]
    fn quote_text_shows_custom_emoji_by_alt_text() {
        assert_eq!(
            quote_text(
                "hi :wave:",
                Some("hi <img data-mx-emoticon src=\"mxc://a/b\" alt=\":wave:\" title=\"wave\">")
            ),
            "hi :wave:"
        );
    }

    #[test]
    fn html_attr_finds_whole_names() {
        assert_eq!(html_attr("img alt='a b' src=x", "alt"), Some("a b"));
        assert_eq!(html_attr("img data-alt=x", "alt"), None);
        assert_eq!(
            html_attr("span data-mx-spoiler", "data-mx-spoiler"),
            Some("")
        );
        assert_eq!(html_attr("img src=x/", "src"), Some("x"));
        assert_eq!(
            html_attr("img title=\"my alt is\" alt='cat'", "alt"),
            Some("cat")
        );
        assert_eq!(
            html_attr(
                "span title=\"x data-mx-spoiler y\" data-mx-spoiler",
                "data-mx-spoiler"
            ),
            Some("")
        );
        assert_eq!(html_attr("IMG ALT=\"cat\"", "alt"), Some("cat"));
    }

    #[test]
    fn edit_needs_own_text_with_an_event_id() {
        assert!(can_edit_message(true, true, Editable::Text));
        assert!(!can_edit_message(false, true, Editable::Text));
        assert!(!can_edit_message(true, false, Editable::Text));
        assert!(!can_edit_message(true, true, Editable::Other));
    }

    #[test]
    fn pinned_needs_an_event_id_in_the_list() {
        let pinned = vec!["$a".to_owned(), "$b".to_owned()];
        assert!(is_pinned(Some("$b"), &pinned));
        assert!(!is_pinned(Some("$c"), &pinned));
        assert!(!is_pinned(None, &pinned));
        assert!(!is_pinned(Some("$a"), &[]));
    }

    #[test]
    fn delete_follows_power_levels() {
        let member = RoomPermissions {
            can_redact_own: true,
            ..RoomPermissions::default()
        };
        let moderator = RoomPermissions {
            can_redact_other: true,
            ..member
        };
        assert!(can_delete_message(true, member));
        assert!(!can_delete_message(false, member));
        assert!(can_delete_message(false, moderator));
        let muted = RoomPermissions::default();
        assert!(!can_delete_message(true, muted));
    }

    #[test]
    fn report_reasons_fall_back_when_blank() {
        assert_eq!(report_reason("  spam  "), "spam");
        assert_eq!(report_reason("   "), "No reason provided");
        assert_eq!(report_reason(""), "No reason provided");
    }
}
