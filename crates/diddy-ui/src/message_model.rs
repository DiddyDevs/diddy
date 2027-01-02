//! View-model logic for replies, edits, reactions and threads, kept apart
//! from GPUI so it can be unit-tested.

use std::rc::Rc;

use diddy_core::{
    EventContent, EventItem, ItemKind, MediaKind, Mention, MessageStyle, Outgoing, PrivateQuote,
    ReactionGroup, ReplyPreview, ReplyState, RoomPermissions, SendState, TimelineItem,
    TrustWarning, UserRef, can_delete_message, link_mentions, media_summary, parse_matrix_link,
    strip_reply_fallback,
};

use crate::copy_picture::COPIES_PICTURES;
use crate::media_model::SaveState;
use crate::rich_text::{self, Block, InlineRun, LinkTarget};
use crate::timeline_model::TimelineIndex;

/// Names listed in a reaction tooltip before "and n others".
const TOOLTIP_NAMES: usize = 3;

/// What the composer's next "send" does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ComposerMode {
    #[default]
    Send,
    /// Answer `event_id`; the bar above the composer quotes it.
    Reply {
        event_id: String,
        sender: String,
        /// For the colour of the name.
        sender_id: String,
        snippet: String,
    },
    /// Replace the text of `event_id`; `original` is what it said before and
    /// `named` whom it linked to, to skip sending an unchanged edit. `seen`:
    /// see [`crate::unsaved_edit_model::UnsavedEdit`].
    Edit {
        event_id: String,
        original: String,
        named: Vec<Mention>,
        seen: Vec<String>,
    },
    /// Answer a message of another room, the group, in the direct chat with its
    /// sender ("Reply Privately").
    ReplyPrivately(PrivateQuote),
}

impl ComposerMode {
    pub fn reply_to(event: &EventItem) -> Option<Self> {
        Some(Self::Reply {
            event_id: event.event_id.clone()?,
            sender: event.sender.name.clone(),
            sender_id: event.sender.id.clone(),
            snippet: preview_text(event)
                .map(|text| {
                    diddy_core::quote_snippet(&text, diddy_core::message_actions::SNIPPET_CHARS)
                })
                .unwrap_or_default(),
        })
    }

    /// The quote that a private reply to `event` of `room_id` carries.
    pub fn private_quote(event: &EventItem, room_id: &str, via: &[String]) -> Option<PrivateQuote> {
        let Self::Reply {
            event_id,
            sender,
            sender_id,
            snippet,
        } = Self::reply_to(event)?
        else {
            return None;
        };
        Some(PrivateQuote {
            room_id: room_id.to_owned(),
            event_id,
            sender_id,
            sender,
            snippet,
            via: via.to_vec(),
        })
    }

    pub fn edit(event: &EventItem) -> Option<Self> {
        event.relations.can_edit.then_some(())?;
        let original = message_text(event)?;
        Some(Self::Edit {
            event_id: event.event_id.clone()?,
            seen: vec![original.clone()],
            original,
            named: edit_mentions(event),
        })
    }

    pub fn is_send(&self) -> bool {
        matches!(self, Self::Send)
    }

    /// The message being answered.
    pub fn reply_id(&self) -> Option<String> {
        match self {
            Self::Reply { event_id, .. } => Some(event_id.clone()),
            // Its message is in another room: nothing here answers it.
            Self::Send | Self::Edit { .. } | Self::ReplyPrivately(_) => None,
        }
    }
}

/// Which actions the hover bar and the context menu offer for a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Available {
    pub react: bool,
    /// Vote in it, if it is a poll. Not in a menu: the answers are buttons.
    pub vote: bool,
    pub reply: bool,
    pub thread: bool,
    /// "Reply Privately", for somebody else's message. The view clears it in a
    /// direct chat.
    pub reply_privately: bool,
    pub edit: bool,
    pub delete: bool,
    pub copy: bool,
    /// Report the message to the server: only for other people's messages.
    pub report: bool,
    /// Read the event's JSON; only with Developer Tools on. Set by the caller,
    /// which knows the settings.
    pub source: bool,
    pub end_poll: bool,
    /// "Pin Message" or "Unpin Message" is offered.
    pub pin: bool,
    /// The message is pinned, so the item reads "Unpin Message". Set by the
    /// view, which knows the room's pinned events.
    pub pinned: bool,
    /// Copy Link: any message the server knows.
    pub link: bool,
    /// "Save message" or, with `Some(true)`, "Remove from saved". The owner
    /// fills in whether it is saved; [`Available::for_event`] says `false`.
    pub save: Option<bool>,
    pub receipts: bool,
    /// Part of the message's text is selected: "Copy" copies just that. Set by
    /// the view, which knows what the user selected.
    pub selection: bool,
    /// "Copy Picture", for a picture or sticker.
    pub copy_picture: bool,
    /// "Download", for a message with a file.
    pub download: bool,
    /// "Show in Folder", for a file that was saved. Set by [`Available::saving`].
    pub show_in_folder: bool,
}

impl Available {
    pub fn for_event(event: &EventItem, permissions: RoomPermissions, in_thread: bool) -> Self {
        let settled = event.event_id.is_some() && event.send_state == SendState::Sent;
        let is_message = matches!(event.content, EventContent::Message { .. });
        let is_state = matches!(event.content, EventContent::State(_));
        // A deleted message leaves nothing to answer, change or delete, and
        // state changes are not messages. The SDK would still allow a reply.
        let present = settled
            && !matches!(
                event.content,
                EventContent::Redacted { .. } | EventContent::State(_)
            );
        let file = match &event.content {
            EventContent::Media(media) if present => Some(media.kind),
            _ => None,
        };
        let replyable = present && event.relations.can_reply;
        let reply = replyable && permissions.can_send_message;
        Self {
            react: replyable && permissions.can_react,
            vote: replyable && permissions.can_vote,
            reply,
            thread: reply && !in_thread && event.relations.thread_root.is_none(),
            // It is written in the direct chat, so this room's power levels
            // have no say.
            reply_privately: replyable && !event.is_own,
            // An edit is a message as well.
            edit: present && event.relations.can_edit && permissions.can_send_message,
            delete: present && can_delete_message(event.is_own, permissions),
            copy: is_message || is_state,
            report: settled && !event.is_own && !is_state,
            source: false,
            end_poll: present
                && permissions.can_end_poll
                && matches!(&event.content, EventContent::Poll(poll) if !poll.ended)
                && (event.is_own || permissions.can_redact_other),
            // The thread panel does not track the room's pins.
            pin: present && permissions.can_pin && !in_thread,
            pinned: false,
            link: settled,
            save: present.then_some(false),
            receipts: settled,
            selection: false,
            copy_picture: COPIES_PICTURES
                && matches!(file, Some(MediaKind::Image | MediaKind::Sticker)),
            download: file.is_some(),
            show_in_folder: false,
        }
    }

    /// Where the save of the message's file is: one that runs is not started again, and a saved
    /// file can be shown where the system opens it for us.
    pub fn saving(&mut self, state: Option<&SaveState>, opens_other_apps: bool) {
        self.download &= SaveState::may_start(state);
        self.show_in_folder =
            self.download && opens_other_apps && matches!(state, Some(SaveState::Saved(_)));
    }

    /// Nothing is more private than a direct chat.
    pub fn in_direct_chat(&mut self, direct: bool) {
        self.reply_privately &= !direct;
    }

    pub fn any(&self) -> bool {
        self.react
            || self.reply
            || self.thread
            || self.reply_privately
            || self.edit
            || self.delete
            || self.copy
            || self.report
            || self.source
            || self.end_poll
            || self.pin
            || self.link
            || self.save.is_some()
            || self.receipts
            || self.copy_picture
            || self.download
    }
}

/// The plain text of a message, without any legacy reply fallback. This is
/// what "copy" puts on the clipboard and what an edit starts from.
pub fn message_text(event: &EventItem) -> Option<String> {
    match &event.content {
        EventContent::Message { body, .. } => Some(strip_reply_fallback(body).to_owned()),
        EventContent::State(content) => Some(content.to_plain()),
        _ => None,
    }
}

/// The mentions of a message about to be edited, each with the text it
/// stands on ("Alice" of a pill), so the edit keeps them as links and pings
/// whoever it still names, and its custom emoji, which stay images. Only a
/// formatted message has them.
pub fn edit_mentions(event: &EventItem) -> Vec<Mention> {
    match &event.content {
        EventContent::Message {
            formatted_html: Some(html),
            ..
        } => mentions_in_html(html),
        _ => Vec::new(),
    }
}

fn mentions_in_html(html: &str) -> Vec<Mention> {
    fn runs_of(runs: &[InlineRun], out: &mut Vec<Mention>) {
        let mut current: Option<Mention> = None;
        for run in runs {
            if let Some(image) = run.image.as_ref().filter(|image| image.emoticon) {
                out.extend(current.take());
                // The text says `:party:`; some clients name the image without
                // the colons.
                out.push(Mention {
                    label: format!(":{}:", run.text.trim_matches(':')),
                    target: image.mxc.clone(),
                });
                continue;
            }
            let target = match &run.link {
                Some(LinkTarget::Mention(rich_text::Mention::User(id))) => Some(id.clone()),
                Some(LinkTarget::Mention(rich_text::Mention::Room(link))) => Some(link.path()),
                _ => None,
            };
            match (target, current.as_mut()) {
                // A pill styled in parts is one mention.
                (Some(id), Some(mention)) if mention.target == id => {
                    mention.label.push_str(&run.text)
                }
                (Some(id), _) => {
                    out.extend(current.take());
                    current = Some(Mention {
                        label: run.text.clone(),
                        target: id,
                    });
                }
                (None, _) => out.extend(current.take()),
            }
        }
        out.extend(current);
    }
    fn blocks_of(block: &Block, out: &mut Vec<Mention>) {
        match block {
            Block::Paragraph(runs) | Block::Heading { content: runs, .. } => runs_of(runs, out),
            Block::Table(rows) => rows.iter().flatten().for_each(|cell| runs_of(cell, out)),
            Block::BlockQuote(blocks) => blocks.iter().for_each(|b| blocks_of(b, out)),
            Block::List { items, .. } => items.iter().flatten().for_each(|b| blocks_of(b, out)),
            Block::Details {
                summary, content, ..
            } => {
                runs_of(summary, out);
                content.iter().for_each(|b| blocks_of(b, out));
            }
            Block::CodeBlock { .. } | Block::HorizontalRule => {}
        }
    }
    let mut out = Vec::new();
    for block in &rich_text::from_html(html).blocks {
        blocks_of(block, &mut out);
    }
    // A link that is written out stays one without a mention.
    out.retain(|mention| {
        let label = mention.label.trim();
        !label.is_empty() && parse_matrix_link(label).is_none()
    });
    let mut seen = std::collections::HashSet::new();
    out.retain(|mention| seen.insert((mention.label.clone(), mention.target.clone())));
    out
}

/// What an edit sends, wherever it was typed (in place, in the composer or
/// in a thread): the kept mentions, and Markdown only when the setting is on,
/// as for a new message.
pub fn edit_outgoing(body: String, mentions: Vec<Mention>, markdown: bool) -> Outgoing {
    Outgoing {
        body,
        mentions,
        plain: !markdown,
        ..Outgoing::default()
    }
}

/// The people, rooms and emoji of two texts, for a field that has the one of `text` now and may get
/// back the one of `before`. Of the same label the first counts.
pub fn named_first(text: &[Mention], before: &[Mention]) -> Vec<Mention> {
    let mut all = text.to_vec();
    for mention in before {
        if !all.contains(mention) {
            all.push(mention.clone());
        }
    }
    all
}

/// The line under an editor whose edit did not go through; the text stays
/// in the editor.
pub fn edit_failed_text(error: &str) -> String {
    diddy_i18n::t!("Could not save the edit: {{error}}", error = error)
}

/// What stands for a message where it is quoted: its text, or for a file its
/// caption or name.
pub fn preview_text(event: &EventItem) -> Option<String> {
    match &event.content {
        EventContent::Media(media) => Some(media_summary(media)),
        EventContent::Poll(poll) => Some(format!("📊 {}", poll.question)),
        EventContent::Message {
            body,
            formatted_html,
            ..
        } => Some(diddy_core::quote_text(body, formatted_html.as_deref())),
        _ => message_text(event),
    }
}

/// The newest message of ours that can still be edited, for the Up key. One
/// past the room's retention time is not on screen any more.
pub fn last_editable(items: &[TimelineItem], expired_before_ms: Option<u64>) -> Option<&EventItem> {
    items.iter().rev().find_map(|item| match &item.kind {
        ItemKind::Event(event) if event.relations.can_edit && !event.expired(expired_before_ms) => {
            Some(event)
        }
        _ => None,
    })
}

/// The newest reply of a thread that the server knows, to tell whether there is
/// something to mark as read. `None` while the thread only has its first
/// message.
pub fn newest_reply<'a>(items: &'a [TimelineItem], root_event_id: &str) -> Option<(&'a str, u64)> {
    items
        .iter()
        .rev()
        .find_map(|item| match &item.kind {
            ItemKind::Event(event) => Some((event.event_id.as_deref()?, event.timestamp_ms)),
            _ => None,
        })
        .filter(|(id, _)| *id != root_event_id)
}

/// What the "N replies" label under a thread panel's root counts: the
/// server's count on the root, or the replies loaded so far when there are
/// more of those (a reply just sent shows before the root's count catches up).
pub fn thread_panel_reply_count(items: &[TimelineItem], root_event_id: &str) -> u32 {
    let mut summary = 0;
    let mut loaded = 0_u32;
    for item in items {
        let ItemKind::Event(event) = &item.kind else {
            continue;
        };
        if event.event_id.as_deref() == Some(root_event_id) {
            summary = event
                .relations
                .thread_summary
                .as_ref()
                .map_or(0, |summary| summary.reply_count);
        } else if !matches!(event.content, EventContent::State(_)) {
            loaded = loaded.saturating_add(1);
        }
    }
    summary.max(loaded)
}

/// The warning of a quoted message. If `items` has it, at `original`, that is
/// the one drawn there, which also knows the messages around it.
pub fn quote_warning(
    items: &[TimelineItem],
    index: &TimelineIndex,
    original: Option<usize>,
    quote: &ReplyPreview,
) -> Option<TrustWarning> {
    let ReplyState::Ready { trust, .. } = &quote.state else {
        return None;
    };
    original.map_or(*trust, |ix| index.warning_at(items, ix))
}

pub fn thread_root_quote(
    items: &[TimelineItem],
    root_event_id: &str,
    in_reply_to: Option<&ReplyPreview>,
) -> ReplyPreview {
    let loaded = items.iter().find_map(|item| match &item.kind {
        ItemKind::Event(event) if event.event_id.as_deref() == Some(root_event_id) => Some(event),
        _ => None,
    });
    thread_root_quote_from_event(loaded, root_event_id, in_reply_to)
}

/// Like [`thread_root_quote`], when the caller already looked up the root
/// event by id without scanning `items`.
pub fn thread_root_quote_from_event(
    loaded: Option<&EventItem>,
    root_event_id: &str,
    in_reply_to: Option<&ReplyPreview>,
) -> ReplyPreview {
    let state = match (loaded, in_reply_to) {
        (Some(root), _) if matches!(root.content, EventContent::Redacted { .. }) => {
            ReplyState::Unavailable
        }
        (Some(root), _) => ReplyState::Ready {
            sender: root.sender.name.clone(),
            sender_id: root.sender.id.clone(),
            sender_avatar: root.sender.avatar_url.clone(),
            snippet: preview_text(root)
                .map(|text| {
                    diddy_core::quote_snippet(&text, diddy_core::message_actions::SNIPPET_CHARS)
                })
                .unwrap_or_default(),
            sent_ms: root.timestamp_ms,
            trust: root.trust,
        },
        (None, Some(reply)) if reply.event_id == root_event_id => reply.state.clone(),
        (None, _) => ReplyState::Loading,
    };
    ReplyPreview {
        elsewhere: None,
        event_id: root_event_id.to_owned(),
        state,
    }
}

/// Row of the message with this event id.
pub fn index_of_event(items: &[TimelineItem], event_id: &str) -> Option<usize> {
    items.iter().position(|item| {
        matches!(&item.kind, ItemKind::Event(event) if event.event_id.as_deref() == Some(event_id))
    })
}

/// Whether a reaction key is a custom emoji, an `mxc://` URL of an image.
pub fn is_custom_reaction(key: &str) -> bool {
    key.starts_with("mxc://")
}

pub fn reaction_shortcode(key: &str) -> String {
    emojis::get(key)
        .and_then(|emoji| {
            emoji
                .shortcodes()
                .find(|code| code.starts_with(|c: char| c.is_ascii_alphabetic()))
                .or(emoji.shortcode())
        })
        .map_or_else(|| key.to_owned(), str::to_owned)
}

/// "Reacted with :thumbsup:", the title of the reaction viewer.
pub fn reaction_viewer_title(key: &str) -> String {
    if is_custom_reaction(key) {
        return diddy_i18n::t!("Reacted with a custom emoji").to_owned();
    }
    diddy_i18n::t!("Reacted with :{{code}}:", code = reaction_shortcode(key))
}

/// The group the viewer shows first: the one named by `initial` (the chip
/// that was right-clicked), else the first.
pub fn viewer_selection(groups: &[ReactionGroup], initial: Option<&str>) -> usize {
    initial
        .and_then(|key| groups.iter().position(|group| group.key == key))
        .unwrap_or(0)
}

/// The people the reaction viewer lists for one reaction, first reaction
/// first, each with their name and picture as the member cache knows them.
pub fn viewer_people(group: &ReactionGroup) -> Vec<UserRef> {
    group
        .sender_ids
        .iter()
        .enumerate()
        .map(|(ix, id)| UserRef {
            id: id.clone(),
            name: group.senders.get(ix).cloned().unwrap_or_else(|| id.clone()),
            avatar_url: group.sender_avatars.get(ix).cloned().flatten(),
        })
        .collect()
}

/// Keep the index tied to the immutable event that supplied the chip. A later
/// reorder cannot redirect a pending click or hover to a different reaction.
#[derive(Clone)]
pub(crate) struct ReactionChip {
    event: Rc<EventItem>,
    index: usize,
}

impl ReactionChip {
    pub fn for_event(event: &Rc<EventItem>) -> impl Iterator<Item = Self> + '_ {
        (0..event.relations.reactions.len()).map(move |index| Self {
            event: event.clone(),
            index,
        })
    }

    pub fn group(&self) -> &ReactionGroup {
        &self.event.relations.reactions[self.index]
    }
}

/// Look up the shortcode and format names only on hover.
pub fn reaction_tooltip(group: &ReactionGroup) -> String {
    let key = &group.key;
    let who = reactors_label(&group.senders, group.count);
    if is_custom_reaction(key) {
        return diddy_i18n::t!("{{who}} reacted with a custom emoji", who = who);
    }
    diddy_i18n::t!(
        "{{who}} reacted with :{{code}}:",
        who = who,
        code = reaction_shortcode(key)
    )
}

/// Who reacted: up to three names, then "and n others" for the rest.
/// `count` is the number of reactors, which may exceed the names we know.
pub fn reactors_label(senders: &[String], count: usize) -> String {
    let total = count.max(senders.len());
    let shown = senders.len().min(TOOLTIP_NAMES);
    let names = &senders[..shown];
    let others = total.saturating_sub(shown);
    match (names, others) {
        ([], 0) => diddy_i18n::t!("Someone").to_owned(),
        ([], n) => diddy_i18n::tn!("{{count}} person", "{{count}} people", n),
        ([one], 0) => one.clone(),
        ([rest @ .., last], 0) => {
            diddy_i18n::t!(
                "{{names}} and {{last}}",
                names = rest.join(", "),
                last = last
            )
        }
        (names, n) => diddy_i18n::tn!(
            "{{names}} and {{count}} other",
            "{{names}} and {{count}} others",
            n,
            names = names.join(", ")
        ),
    }
}

/// "1 reply" / "n replies".
pub fn thread_reply_count_label(replies: u32) -> String {
    diddy_i18n::tn!("{{count}} reply", "{{count}} replies", replies)
}

/// What a thread's unread badge says; `None` for a plain dot.
pub fn thread_unread_count_label(count: u64) -> Option<String> {
    (count > 0).then(|| crate::rail::badge_label(count))
}

/// The trimmed text to send, or `None` if there is nothing to send. An edit
/// that changes nothing is not sent either: `original` is the text and the
/// mentions it started from.
pub fn outgoing_text(
    input: &str,
    mentions: &[Mention],
    original: Option<(&str, &[Mention])>,
) -> Option<String> {
    let text = input.trim();
    // Somebody else of the same name reads the same but links elsewhere.
    let unchanged = |(original, named): (&str, &[Mention])| {
        let original = original.trim();
        original == text && link_mentions(original, named) == link_mentions(text, mentions)
    };
    if text.is_empty() || original.is_some_and(unchanged) {
        return None;
    }
    Some(text.to_owned())
}

/// Whether the card of a message that was not sent has its buttons below the reason, because
/// `room` px are too few for both side by side.
pub fn not_sent_stacks(room: f32) -> bool {
    // The longest words for them, in German, and a few of the reason.
    room < 460.
}

/// What the parsed text of a message was made from, to tell when it has to be
/// parsed again.
#[derive(Debug, PartialEq, Eq)]
pub struct BodySource {
    text: String,
    /// Kept alongside formatted HTML so link-card extraction invalidates if
    /// the plain body ever changes independently.
    plain_body: Option<String>,
    /// The sender's name if the text starts with it (an emote).
    emote_by: Option<String>,
    /// The note after an edited text, in the language it was made in.
    note: Option<String>,
}

#[derive(PartialEq, Eq)]
struct SourceParts<'a> {
    text: &'a str,
    plain_body: Option<&'a str>,
    emote_by: Option<&'a str>,
    note: Option<&'a str>,
}

impl BodySource {
    /// `None` if `event` is no text message.
    pub fn of(event: &EventItem, edited_note: &str) -> Option<Self> {
        let parts = source_parts(event, edited_note)?;
        Some(Self {
            text: parts.text.to_owned(),
            plain_body: parts.plain_body.map(str::to_owned),
            emote_by: parts.emote_by.map(str::to_owned),
            note: parts.note.map(str::to_owned),
        })
    }

    /// Whether `event` still has this source. Asked for every row in every
    /// frame, so it compares without copying the text.
    pub fn is_of(&self, event: &EventItem, edited_note: &str) -> bool {
        source_parts(event, edited_note)
            == Some(SourceParts {
                text: self.text.as_str(),
                plain_body: self.plain_body.as_deref(),
                emote_by: self.emote_by.as_deref(),
                note: self.note.as_deref(),
            })
    }
}

/// The text a message is parsed from, whose name goes before it and the note
/// after it.
fn source_parts<'a>(event: &'a EventItem, edited_note: &'a str) -> Option<SourceParts<'a>> {
    let EventContent::Message {
        style,
        body,
        formatted_html,
        edited,
    } = &event.content
    else {
        return None;
    };
    Some(SourceParts {
        text: formatted_html.as_ref().unwrap_or(body),
        plain_body: formatted_html.as_ref().map(|_| body.as_str()),
        emote_by: (*style == MessageStyle::Emote).then_some(event.sender.name.as_str()),
        note: edited.then_some(edited_note),
    })
}

/// The name `user_id` goes by in the loaded timeline: that of their newest message.
pub fn sender_name_in<'a>(items: &'a [TimelineItem], user_id: &str) -> Option<&'a str> {
    items.iter().rev().find_map(|item| match &item.kind {
        ItemKind::Event(event) if event.sender.id == user_id => Some(event.sender.name.as_str()),
        _ => None,
    })
}

/// Whether a row of `items` shows `user_id` as the sender of its message or
/// of the one it replies to.
pub fn shows_sender(items: &[TimelineItem], user_id: &str) -> bool {
    items.iter().any(|item| match &item.kind {
        ItemKind::Event(event) => {
            event.sender.id == user_id
                || matches!(
                    &event.relations.in_reply_to,
                    Some(reply) if matches!(
                        &reply.state,
                        ReplyState::Ready { sender_id, .. } if sender_id == user_id
                    )
                )
        }
        _ => false,
    })
}

pub fn is_for_me(event: &EventItem, own_user: Option<&str>, pills_me: bool) -> bool {
    if event.is_own {
        return false;
    }
    let replies_to_me = matches!(
        (&event.relations.in_reply_to, own_user),
        (Some(reply), Some(own))
            if matches!(&reply.state, ReplyState::Ready { sender_id, .. } if sender_id == own)
    );
    event.mentions_me || pills_me || replies_to_me
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use diddy_core::{
        MessageRelations, SendState, ThreadSummary, TrustReason, TrustSeverity, UserRef,
    };

    #[test]
    fn a_phone_and_a_thread_have_the_buttons_below_the_reason() {
        use crate::messenger_model::{shape, widest_bubble};
        use crate::timeline_model::columns;
        let own = shape(true, true, true);
        // An iPhone, and the panel of a thread.
        for width in [375., 393., 430., 400.] {
            assert!(not_sent_stacks(widest_bubble(
                width,
                own,
                columns(1., true),
                true
            )));
        }
        assert!(not_sent_stacks(crate::timeline_model::phone_message_width(
            430., 1.
        )));
        assert!(!not_sent_stacks(widest_bubble(
            900.,
            own,
            columns(1., false),
            false
        )));
    }

    #[test]
    fn an_edit_keeps_mentions_and_the_markdown_setting() {
        let mentions = mentions_in_html(
            "<p><a href='https://matrix.to/#/@alice:x'>Alice</a>: see \
             <a href='https://matrix.to/#/!r:x'>General</a> and \
             <a href='https://example.org'>this</a>, \
             <a href='https://matrix.to/#/@alice:x'>Alice</a></p>",
        );
        assert_eq!(
            mentions,
            [
                Mention {
                    label: "Alice".into(),
                    target: "@alice:x".into()
                },
                Mention {
                    label: "General".into(),
                    target: "!r:x".into()
                },
            ]
        );
        assert!(mentions_in_html("<p>no pills</p>").is_empty());
        // A number is no room: linked, everyone would get a dead link.
        assert!(mentions_in_html("<strong>see</strong> #123 @ noon, !important").is_empty());
        // A link to a message keeps the message and the servers that know the
        // room; one that is written out is no name to look for in the text.
        assert_eq!(
            mentions_in_html(
                "<a href='https://matrix.to/#/!r:x/$e?via=x&amp;via=y'>the plan</a> \
                 <a href='https://matrix.to/#/@alice:x'>https://matrix.to/#/@alice:x</a>"
            ),
            [Mention {
                label: "the plan".into(),
                target: "!r:x/$e?via=x&via=y".into()
            }]
        );
        let outgoing = edit_outgoing("Alice: fixed".into(), mentions.clone(), false);
        assert!(outgoing.plain);
        assert_eq!(outgoing.mentions, mentions);
        assert!(!edit_outgoing("x".into(), Vec::new(), true).plain);
        assert_eq!(
            edit_failed_text("offline"),
            "Could not save the edit: offline"
        );
    }

    #[test]
    fn an_edit_keeps_custom_emoji() {
        let mentions = mentions_in_html(
            "<img data-mx-emoticon src='mxc://x/1' alt=':fire:'> \
             <img data-mx-emoticon src='mxc://x/2' alt='party'> \
             <img src='mxc://x/3' alt='a picture'>",
        );
        let named = |label: &str, target: &str| Mention {
            label: label.into(),
            target: target.into(),
        };
        assert_eq!(
            mentions,
            [named(":fire:", "mxc://x/1"), named(":party:", "mxc://x/2")]
        );
        let edited = ":fire: :party: :cat: now";
        assert_eq!(
            crate::emoji::replace_shortcodes(edited, &mentions, emojis::SkinTone::Default),
            ":fire: :party: 🐱 now"
        );
    }

    pub(crate) fn event(id: &str, own: bool, editable: bool) -> TimelineItem {
        TimelineItem {
            id: id.into(),
            kind: ItemKind::Event(EventItem {
                event_id: Some(format!("${id}")),
                transaction_id: None,
                sender: UserRef {
                    id: "@a:example.org".into(),
                    name: "Alice".into(),
                    avatar_url: None,
                },
                timestamp_ms: 0,
                is_own: own,
                send_state: SendState::Sent,
                read_receipts: Vec::new(),
                content: EventContent::Message {
                    style: MessageStyle::Text,
                    body: id.into(),
                    formatted_html: None,
                    edited: false,
                },
                category: Default::default(),
                is_state: false,
                mentions_me: false,
                card: None,
                card_action: false,
                trust: None,
                turns_on_encryption: false,
                encrypted: false,
                relations: MessageRelations {
                    can_edit: editable,
                    ..MessageRelations::default()
                },
            }),
        }
    }

    fn group(count: usize, names: &[&str]) -> ReactionGroup {
        ReactionGroup {
            key: "👍".into(),
            count,
            own: false,
            senders: names.iter().map(|n| (*n).into()).collect(),
            sender_ids: names.iter().map(|n| format!("@{n}:x.org")).collect(),
            sender_avatars: vec![None; names.len()],
        }
    }

    fn event_of(item: TimelineItem) -> EventItem {
        match item.kind {
            ItemKind::Event(event) => event,
            _ => unreachable!(),
        }
    }

    fn text_event(text: &str, html: Option<&str>, kind: MessageStyle) -> EventItem {
        let mut event = event_of(event("a", false, false));
        event.content = EventContent::Message {
            style: kind,
            body: text.into(),
            formatted_html: html.map(str::to_owned),
            edited: false,
        };
        event
    }

    #[test]
    fn a_text_is_parsed_again_when_what_it_shows_changed() {
        let mut event = text_event("a", None, MessageStyle::Text);
        let source = BodySource::of(&event, " (edited)").expect("a text");
        assert!(source.is_of(&event, " (edited)"));
        // The sender's name is no part of an ordinary text.
        event.sender.name = "Other".into();
        assert!(source.is_of(&event, " (edited)"));
        for changed in [
            text_event("b", None, MessageStyle::Text),
            text_event("a", Some("<b>a</b>"), MessageStyle::Text),
            text_event("a", None, MessageStyle::Emote),
        ] {
            assert!(!source.is_of(&changed, " (edited)"));
        }
        let EventContent::Message { edited, .. } = &mut event.content else {
            panic!("a text");
        };
        *edited = true;
        assert!(!source.is_of(&event, " (edited)"));
        // The note is part of it, in the language it was written in.
        let noted = BodySource::of(&event, " (edited)").expect("a text");
        assert!(!noted.is_of(&event, " (bearbeitet)"));
    }

    #[test]
    fn an_emote_is_parsed_again_for_a_new_name_and_other_events_never() {
        let mut event = text_event("waves", None, MessageStyle::Emote);
        let source = BodySource::of(&event, "").expect("a text");
        event.sender.name = "New name".into();
        assert!(!source.is_of(&event, ""));
        event.content = EventContent::Unsupported;
        assert!(BodySource::of(&event, "").is_none());
        assert!(!source.is_of(&event, ""));
    }

    #[test]
    fn senders_are_named_by_their_newest_message() {
        let mut older = event("a", false, false);
        let mut newer = event("b", false, false);
        if let ItemKind::Event(e) = &mut older.kind {
            e.sender.name = "Old".into();
        }
        if let ItemKind::Event(e) = &mut newer.kind {
            e.sender.name = "New".into();
        }
        let items = vec![older, newer];
        assert_eq!(sender_name_in(&items, "@a:example.org"), Some("New"));
        assert_eq!(sender_name_in(&items, "@b:example.org"), None);
    }

    #[test]
    fn rows_for_me_are_mentions_and_replies_by_others() {
        let me = Some("@me:example.org");
        let mut message = event_of(event("a", false, false));
        assert!(!is_for_me(&message, me, false));
        assert!(is_for_me(&message, me, true));
        message.mentions_me = true;
        assert!(is_for_me(&message, me, false));
        message.mentions_me = false;
        message.relations.in_reply_to = Some(ReplyPreview {
            elsewhere: None,
            event_id: "$x".into(),
            state: ReplyState::Ready {
                sender: "Me".into(),
                sender_id: "@me:example.org".into(),
                sender_avatar: None,
                snippet: "hi".into(),
                sent_ms: 0,
                trust: None,
            },
        });
        assert!(is_for_me(&message, me, false));
        assert!(!is_for_me(&message, Some("@other:example.org"), false));
        // Our own messages are never tinted.
        message.is_own = true;
        message.mentions_me = true;
        assert!(!is_for_me(&message, me, true));
    }

    #[test]
    fn custom_reactions_are_images_and_named_so() {
        assert!(is_custom_reaction("mxc://example.org/abc"));
        assert!(!is_custom_reaction("👍"));
        let mut custom = group(2, &["Ava", "Leo"]);
        custom.key = "mxc://example.org/abc".into();
        assert_eq!(
            reaction_tooltip(&custom),
            "Ava and Leo reacted with a custom emoji"
        );
    }

    #[test]
    fn the_viewer_names_the_emoji_and_opens_on_the_clicked_chip() {
        assert_eq!(reaction_viewer_title("👍"), "Reacted with :thumbsup:");
        assert_eq!(
            reaction_viewer_title("mxc://x.org/a"),
            "Reacted with a custom emoji"
        );
        let mut second = group(1, &["A"]);
        second.key = "❤️".into();
        let groups = [group(1, &["A"]), second];
        assert_eq!(viewer_selection(&groups, Some("❤️")), 1);
        assert_eq!(viewer_selection(&groups, Some("🎉")), 0);
        assert_eq!(viewer_selection(&groups, None), 0);
        assert_eq!(viewer_selection(&[], Some("x")), 0);
    }

    #[test]
    fn viewer_lists_people_with_their_pictures() {
        let mut thumbs = group(2, &["ava", "leo"]);
        thumbs.sender_avatars = vec![Some("mxc://x.org/ava".into()), None];
        let people = viewer_people(&thumbs);
        assert_eq!(people.len(), 2);
        assert_eq!(people[0].id, "@ava:x.org");
        assert_eq!(people[0].name, "ava");
        assert_eq!(people[0].avatar_url.as_deref(), Some("mxc://x.org/ava"));
        assert_eq!(people[1].name, "leo");
        assert_eq!(people[1].avatar_url, None);
    }

    #[test]
    fn viewer_falls_back_to_the_id_without_a_name() {
        let mut thumbs = group(1, &["ava"]);
        thumbs.senders.clear();
        thumbs.sender_avatars.clear();
        let people = viewer_people(&thumbs);
        assert_eq!(people[0].name, "@ava:x.org");
        assert_eq!(people[0].avatar_url, None);
    }

    #[test]
    fn a_reply_to_a_file_quotes_its_name() {
        let TimelineItem {
            kind: ItemKind::Event(mut file),
            ..
        } = event("$file", false, false)
        else {
            panic!("expected an event");
        };
        file.content = EventContent::Media(Box::new(diddy_core::MediaContent {
            kind: diddy_core::MediaKind::File,
            filename: "report.pdf".into(),
            caption: None,
            mimetype: None,
            size: None,
            width: None,
            height: None,
            blurhash: None,
            duration_ms: None,
            source: diddy_core::MediaSourceRef::Plain("mxc://a/b".into()),
            preview: None,
            animated: false,
            upload: None,
            spoiler: None,
            voice: None,
        }));
        let Some(ComposerMode::Reply { snippet, .. }) = ComposerMode::reply_to(&file) else {
            panic!("expected a reply");
        };
        assert_eq!(snippet, "report.pdf");
        // There is no text to copy or to edit.
        assert_eq!(message_text(&file), None);
    }

    #[test]
    fn pictures_can_be_copied_and_every_file_downloaded_once_it_is_sent() {
        let mut message = event_of(event("$file", true, false));
        let offered = |event: &EventItem| {
            let available = Available::for_event(event, RoomPermissions::default(), false);
            (available.copy_picture, available.download)
        };
        assert_eq!(offered(&message), (false, false));
        for (kind, copies) in [
            (MediaKind::Image, true),
            (MediaKind::Sticker, true),
            (MediaKind::Video, false),
            (MediaKind::Audio, false),
            (MediaKind::File, false),
        ] {
            message.content = EventContent::Media(Box::new(diddy_core::MediaContent {
                kind,
                filename: "cat.png".into(),
                caption: None,
                mimetype: None,
                size: None,
                width: None,
                height: None,
                blurhash: None,
                duration_ms: None,
                source: diddy_core::MediaSourceRef::Plain("mxc://a/b".into()),
                preview: None,
                animated: false,
                upload: None,
                spoiler: None,
                voice: None,
            }));
            assert_eq!(offered(&message), (copies, true), "{kind:?}");
        }
        // What is still uploading has nothing to download yet.
        message.send_state = SendState::Sending;
        assert_eq!(offered(&message), (false, false));
    }

    #[test]
    fn a_reply_to_markdown_quotes_the_rendered_text() {
        let mut message = event_of(event("x", false, true));
        message.content = EventContent::Message {
            style: MessageStyle::Text,
            body: "Hallo **fett**".into(),
            formatted_html: Some("Hallo <strong>fett</strong>".into()),
            edited: false,
        };
        let Some(ComposerMode::Reply { snippet, .. }) = ComposerMode::reply_to(&message) else {
            panic!("expected a reply");
        };
        assert_eq!(snippet, "Hallo fett");
        // Copying and editing still start from what was typed.
        assert_eq!(message_text(&message).as_deref(), Some("Hallo **fett**"));
    }

    #[test]
    fn only_other_peoples_messages_are_answered_privately() {
        // Writing in the group is not needed: the answer goes elsewhere.
        let read_only = RoomPermissions::default();
        let mut other = event_of(event("a", false, false));
        other.relations.can_reply = true;
        let mut actions = Available::for_event(&other, read_only, false);
        assert!(actions.reply_privately && !actions.reply && actions.any());
        assert!(Available::for_event(&other, read_only, true).reply_privately);
        actions.in_direct_chat(false);
        assert!(actions.reply_privately);
        actions.in_direct_chat(true);
        assert!(!actions.reply_privately);
        let mut own = event_of(event("b", true, true));
        own.relations.can_reply = true;
        assert!(!Available::for_event(&own, read_only, false).reply_privately);
        let mut deleted = other.clone();
        deleted.content = EventContent::Redacted { reason: None };
        assert!(!Available::for_event(&deleted, read_only, false).reply_privately);
        let mut pending = other.clone();
        pending.send_state = SendState::Sending;
        assert!(!Available::for_event(&pending, read_only, false).reply_privately);
    }

    #[test]
    fn a_private_reply_quotes_the_message_and_answers_nothing_here() {
        let other = event_of(event("a", false, false));
        let via = ["x.org".to_owned()];
        let quote = ComposerMode::private_quote(&other, "!group:x", &via).unwrap();
        assert_eq!(quote.room_id, "!group:x");
        assert_eq!(quote.event_id, "$a");
        assert_eq!(quote.sender_id, other.sender.id);
        assert_eq!(quote.via, via);
        assert_eq!(ComposerMode::ReplyPrivately(quote).reply_id(), None);
    }

    #[test]
    fn up_arrow_picks_the_newest_editable_message() {
        let items = [
            event("a", true, true),
            event("b", true, true),
            event("c", false, false),
        ];
        let found = last_editable(&items, None).and_then(|e| e.event_id.as_deref());
        assert_eq!(found, Some("$b"));
        assert!(last_editable(&items[2..], None).is_none());
        assert!(last_editable(&[], None).is_none());
        assert!(last_editable(&items, Some(1)).is_none());
    }

    #[test]
    fn a_thread_receipt_keeps_the_displayed_position_when_the_tail_advances() {
        let mut items = vec![event("root", false, false), event("a", false, false)];
        if let ItemKind::Event(reply) = &mut items[1].kind {
            reply.timestamp_ms = 10;
        }
        let (id, timestamp_ms) = newest_reply(&items, "$root").unwrap();
        let pending = (id.to_owned(), timestamp_ms);
        items.push(event("b", false, false));
        assert_eq!(newest_reply(&items, "$root").unwrap().0, "$b");
        assert_eq!(pending, ("$a".to_owned(), 10));
    }

    #[test]
    fn newest_reply_is_never_the_root() {
        let items = [event("root", false, false), event("a", false, false)];
        assert_eq!(newest_reply(&items, "$root"), Some(("$a", 0)));
        assert_eq!(newest_reply(&items[..1], "$root"), None);
        assert_eq!(newest_reply(&[], "$root"), None);
    }

    #[test]
    fn thread_panel_counts_replies_without_the_root() {
        let mut items = vec![event("root", false, false)];
        assert_eq!(thread_panel_reply_count(&items, "$root"), 0);
        items.push(event("a", false, false));
        items.push(event("b", false, false));
        assert_eq!(thread_panel_reply_count(&items, "$root"), 2);
        // Older replies not loaded yet: the root's count wins.
        if let ItemKind::Event(root) = &mut items[0].kind {
            root.relations.thread_summary = Some(ThreadSummary {
                reply_count: 9,
                latest: None,
            });
        }
        assert_eq!(thread_panel_reply_count(&items, "$root"), 9);
        assert_eq!(
            thread_reply_count_label(thread_panel_reply_count(&items[..1], "$root")),
            "9 replies"
        );
    }

    #[test]
    fn finds_the_row_of_an_event() {
        let items = [event("a", false, false), event("b", false, false)];
        assert_eq!(index_of_event(&items, "$b"), Some(1));
        assert_eq!(index_of_event(&items, "$zzz"), None);
    }

    #[test]
    fn the_mentions_of_the_text_in_the_field_come_first() {
        use std::slice::from_ref;
        let to = |target: &str| Mention {
            label: "@Al".into(),
            target: target.into(),
        };
        let (one, two) = (to("@al:one.org"), to("@al:two.org"));
        let both = [two.clone(), one.clone()];
        assert_eq!(named_first(from_ref(&two), from_ref(&one)), both);
        assert_eq!(named_first(&both, &both), both);
        assert_eq!(named_first(&[], from_ref(&one)), [one]);
    }

    #[test]
    fn edit_mode_needs_an_editable_message() {
        let ItemKind::Event(editable) = &event("a", true, true).kind else {
            unreachable!()
        };
        let ItemKind::Event(readonly) = &event("b", false, false).kind else {
            unreachable!()
        };
        assert_eq!(
            ComposerMode::edit(editable),
            Some(ComposerMode::Edit {
                event_id: "$a".into(),
                original: "a".into(),
                named: Vec::new(),
                seen: vec!["a".into()],
            })
        );
        assert_eq!(ComposerMode::edit(readonly), None);
    }

    #[test]
    fn reply_mode_quotes_the_message() {
        let ItemKind::Event(source) = &event("hello", false, false).kind else {
            unreachable!()
        };
        assert_eq!(
            ComposerMode::reply_to(source),
            Some(ComposerMode::Reply {
                event_id: "$hello".into(),
                sender: "Alice".into(),
                sender_id: "@a:example.org".into(),
                snippet: "hello".into(),
            })
        );
    }

    #[test]
    fn chips_share_the_rendered_groups_across_reorders() {
        let mut item = event_of(event("a", false, false));
        let mut custom = group(1, &["A", "B", "C", "D"]);
        custom.key = "mxc://example.org/abc".into();
        custom.own = true;
        item.relations.reactions = vec![group(1, &["Leo"]), custom];
        let mut snapshot = Rc::new(item);
        let chip = ReactionChip::for_event(&snapshot).nth(1).unwrap();
        assert!(std::ptr::eq(chip.group(), &snapshot.relations.reactions[1]));

        let groups = &mut Rc::make_mut(&mut snapshot).relations.reactions;
        groups.swap(0, 1);
        groups[0].own = false;
        groups[0].count = 8;
        let updated = ReactionChip::for_event(&snapshot).next().unwrap();
        assert_eq!(updated.group().key, chip.group().key);
        assert!(chip.group().own);
        assert!(!updated.group().own);
        assert_eq!(
            reaction_tooltip(chip.group()),
            "A, B, C and 1 other reacted with a custom emoji"
        );
        assert_eq!(
            reaction_tooltip(updated.group()),
            "A, B, C and 5 others reacted with a custom emoji"
        );
    }

    #[test]
    fn reaction_tooltips_name_the_senders() {
        let thumbs = reaction_shortcode("👍");
        assert_eq!(
            reaction_tooltip(&group(1, &["Ava"])),
            format!("Ava reacted with :{thumbs}:")
        );
        assert_eq!(
            reaction_tooltip(&group(2, &["Ava", "Leo"])),
            format!("Ava and Leo reacted with :{thumbs}:")
        );
        assert_eq!(
            reaction_tooltip(&group(3, &["Ava", "Bob", "Cy"])),
            format!("Ava, Bob and Cy reacted with :{thumbs}:")
        );
        assert_eq!(
            reaction_tooltip(&group(5, &["A", "B", "C", "D", "E"])),
            format!("A, B, C and 2 others reacted with :{thumbs}:")
        );
        assert_eq!(
            reaction_tooltip(&group(4, &["A", "B", "C", "D"])),
            format!("A, B, C and 1 other reacted with :{thumbs}:")
        );
    }

    #[test]
    fn reactors_label_counts_reactors_we_do_not_know_by_name() {
        assert_eq!(reactors_label(&[], 0), "Someone");
        assert_eq!(reactors_label(&[], 3), "3 people");
        assert_eq!(
            reactors_label(&["A".into(), "B".into()], 4),
            "A, B and 2 others"
        );
    }

    #[test]
    fn reaction_shortcodes_fall_back_to_the_key() {
        assert_eq!(
            reaction_shortcode("mxc://example.org/abc"),
            "mxc://example.org/abc"
        );
    }

    #[test]
    fn actions_depend_on_ownership_and_permissions() {
        let ItemKind::Event(mut own) = event("a", true, true).kind else {
            unreachable!()
        };
        own.relations.can_reply = true;
        let member = RoomPermissions {
            can_redact_own: true,
            can_send_message: true,
            can_react: true,
            can_end_poll: true,
            ..RoomPermissions::default()
        };
        let actions = Available::for_event(&own, member, false);
        assert!(actions.react && actions.reply && actions.thread && actions.edit);
        assert!(actions.delete && actions.copy);
        assert!(!Available::for_event(&own, member, true).thread);

        let mut other = own.clone();
        other.is_own = false;
        other.relations.can_edit = false;
        let actions = Available::for_event(&other, member, false);
        assert!(!actions.edit && !actions.delete);
        let moderator = RoomPermissions {
            can_redact_other: true,
            ..member
        };
        assert!(Available::for_event(&other, moderator, false).delete);

        // Polls end from the thread panel too, by whoever may end them.
        let mut poll = own.clone();
        poll.content = EventContent::Poll(Box::new(diddy_core::PollContent {
            question: "Lunch?".into(),
            answers: Vec::new(),
            max_selections: 1,
            disclosed: true,
            ended: false,
        }));
        assert!(Available::for_event(&poll, member, true).end_poll);
        let mut theirs = poll.clone();
        theirs.is_own = false;
        assert!(!Available::for_event(&theirs, member, true).end_poll);
        assert!(Available::for_event(&theirs, moderator, true).end_poll);
    }

    #[test]
    fn a_room_to_read_offers_only_what_it_accepts() {
        let mut news = event_of(event("a", false, false));
        news.relations.can_reply = true;
        let offered = |event: &EventItem, permissions| {
            let actions = Available::for_event(event, permissions, false);
            assert!(!actions.reply && !actions.thread && !actions.edit && !actions.end_poll);
            assert!(actions.copy && actions.link && actions.report != event.is_own);
            (actions.react, actions.vote)
        };
        let reader = RoomPermissions::default();
        assert_eq!(offered(&news, reader), (false, false));
        // Often everybody may react, and polls have a level of their own.
        let react = RoomPermissions {
            can_react: true,
            ..reader
        };
        assert_eq!(offered(&news, react), (true, false));
        let vote = RoomPermissions {
            can_vote: true,
            ..reader
        };
        assert_eq!(offered(&news, vote), (false, true));
        // What we wrote there before we lost the right to.
        let mut own = event_of(event("b", true, true));
        own.relations.can_reply = true;
        assert_eq!(offered(&own, reader), (false, false));
    }

    #[test]
    fn unsent_and_deleted_messages_offer_little() {
        let ItemKind::Event(mut pending) = event("a", true, true).kind else {
            unreachable!()
        };
        pending.send_state = SendState::Sending;
        pending.relations.can_reply = true;
        let all = RoomPermissions {
            can_redact_own: true,
            can_redact_other: true,
            can_send_message: true,
            can_react: true,
            can_vote: true,
            can_end_poll: true,
            can_notify_room: true,
            can_pin: true,
        };
        let actions = Available::for_event(&pending, all, false);
        assert!(!actions.react && !actions.edit && !actions.delete);

        pending.send_state = SendState::Sent;
        pending.content = EventContent::Redacted { reason: None };
        assert_eq!(
            Available::for_event(&pending, all, false),
            Available {
                link: true,
                receipts: true,
                ..Available::default()
            }
        );
    }

    #[test]
    fn state_rows_offer_copy_text_and_copy_link_only() {
        let ItemKind::Event(mut state) = event("s", false, false).kind else {
            unreachable!()
        };
        state.relations.can_reply = true;
        state.content = EventContent::State(diddy_core::state_text::StateContent {
            kind: diddy_core::state_text::StateKind::Join,
            sentence: diddy_core::state_text::StateSentence::NoChange,
        });
        let all = RoomPermissions {
            can_redact_own: true,
            can_redact_other: true,
            can_send_message: true,
            can_react: true,
            can_vote: true,
            can_end_poll: true,
            can_notify_room: true,
            can_pin: true,
        };
        assert_eq!(
            Available::for_event(&state, all, false),
            Available {
                copy: true,
                link: true,
                receipts: true,
                ..Available::default()
            }
        );
        // Not before the server has the event: there is nothing to link to yet.
        state.send_state = SendState::Sending;
        let sending = Available::for_event(&state, all, false);
        assert!(!sending.link && !sending.receipts);
    }

    #[test]
    fn thread_labels_pluralise() {
        assert_eq!(thread_reply_count_label(1), "1 reply");
        assert_eq!(thread_reply_count_label(0), "0 replies");
        assert_eq!(thread_reply_count_label(7), "7 replies");
    }

    #[test]
    fn thread_replies_in_the_room_offer_no_reply_in_thread() {
        let member = RoomPermissions {
            can_send_message: true,
            can_react: true,
            ..RoomPermissions::default()
        };
        let mut reply = event_of(event("r", false, false));
        reply.relations.can_reply = true;
        assert!(Available::for_event(&reply, member, false).thread);
        reply.relations.thread_root = Some("$root".into());
        let actions = Available::for_event(&reply, member, false);
        assert!(!actions.thread);
        // Answering it in the room and reacting stay.
        assert!(actions.reply && actions.react);
    }

    #[test]
    fn thread_row_quotes_the_loaded_root() {
        let items = vec![event("root", false, false), event("r", false, false)];
        let fallback = ReplyPreview {
            elsewhere: None,
            event_id: "$other".into(),
            state: ReplyState::Loading,
        };
        let quote = thread_root_quote(&items, "$root", Some(&fallback));
        assert_eq!(quote.event_id, "$root");
        assert_eq!(
            quote.state,
            ReplyState::Ready {
                sender: "Alice".into(),
                sender_id: "@a:example.org".into(),
                sender_avatar: None,
                snippet: "root".into(),
                sent_ms: 0,
                trust: None,
            }
        );
    }

    #[test]
    fn a_quote_has_the_mark_its_original_has_in_the_list() {
        let warning = |reason| TrustWarning {
            severity: TrustSeverity::Red,
            reason,
        };
        let loaded = warning(TrustReason::UnsignedDevice);
        let quote = |state| ReplyPreview {
            elsewhere: None,
            event_id: "$root".into(),
            state,
        };
        let ready = quote(ReplyState::Ready {
            sender: "Bob".into(),
            sender_id: "@b:example.org".into(),
            sender_avatar: None,
            snippet: "hi".into(),
            sent_ms: 0,
            trust: Some(loaded),
        });
        let warned = |items: &[TimelineItem], original, quote: &ReplyPreview| {
            let mut index = TimelineIndex::default();
            index.rebuild(items);
            quote_warning(items, &index, original, quote)
        };
        assert_eq!(warned(&[], None, &ready), Some(loaded));
        assert_eq!(warned(&[], None, &quote(ReplyState::Loading)), None);

        let mut items = vec![event("root", false, false), event("r", false, false)];
        assert_eq!(warned(&items, Some(0), &ready), None);
        let clear = warning(TrustReason::SentInClear);
        let ItemKind::Event(root) = &mut items[0].kind else {
            unreachable!()
        };
        root.trust = Some(clear);
        assert_eq!(warned(&items, Some(0), &ready), Some(clear));
        let deleted = quote(ReplyState::Unavailable);
        assert_eq!(warned(&items, Some(0), &deleted), None);
        // From before the room was encrypted, which only the list can tell.
        let ItemKind::Event(reply) = &mut items[1].kind else {
            unreachable!()
        };
        reply.turns_on_encryption = true;
        assert_eq!(warned(&items, Some(0), &ready), None);
    }

    #[test]
    fn thread_row_without_the_root_uses_a_quote_of_it_or_waits() {
        let items = vec![event("r", false, false)];
        let root = ReplyPreview {
            elsewhere: None,
            event_id: "$root".into(),
            state: ReplyState::Ready {
                sender: "Bob".into(),
                sender_id: "@b:example.org".into(),
                sender_avatar: None,
                snippet: "hi".into(),
                sent_ms: 0,
                trust: None,
            },
        };
        assert_eq!(thread_root_quote(&items, "$root", Some(&root)), root);
        // The reply fallback of a later reply points at the previous reply,
        // not at the root.
        let previous = ReplyPreview {
            elsewhere: None,
            event_id: "$r".into(),
            ..root.clone()
        };
        assert_eq!(
            thread_root_quote(&items, "$root", Some(&previous)).state,
            ReplyState::Loading
        );
        assert_eq!(
            thread_root_quote(&items, "$root", None).state,
            ReplyState::Loading
        );
    }

    #[test]
    fn thread_row_of_a_deleted_root_says_it_is_gone() {
        let mut root = event("root", false, false);
        if let ItemKind::Event(e) = &mut root.kind {
            e.content = EventContent::Redacted { reason: None };
        }
        assert_eq!(
            thread_root_quote(&[root], "$root", None).state,
            ReplyState::Unavailable
        );
    }

    #[test]
    fn thread_unread_badge_shows_a_dot_without_a_count() {
        assert_eq!(thread_unread_count_label(0), None);
        assert_eq!(thread_unread_count_label(3), Some("3".into()));
        assert_eq!(thread_unread_count_label(99), Some("99".into()));
        assert_eq!(thread_unread_count_label(100), Some("99+".into()));
    }

    #[test]
    fn outgoing_text_skips_empty_and_unchanged() {
        let edit = |text, original| outgoing_text(text, &[], Some((original, &[])));
        assert_eq!(outgoing_text("  hi ", &[], None), Some("hi".into()));
        assert_eq!(outgoing_text("   ", &[], None), None);
        assert_eq!(edit("same", "same"), None);
        assert_eq!(edit("new", "old"), Some("new".into()));
    }

    #[test]
    fn an_edit_that_names_somebody_else_is_sent() {
        let to = |label: &str, target: &str| Mention {
            label: label.into(),
            target: target.into(),
        };
        let al = to("@Alex", "@alex:one.org");
        let other = to("@Alex", "@alex:two.org");
        let bo = to("@Bo", "@bo:one.org");
        let text = "hi @Alex";
        let edit = |mentions: &[Mention], named: &[Mention]| {
            outgoing_text(text, mentions, Some((text, named)))
        };
        let (al, other) = (std::slice::from_ref(&al), std::slice::from_ref(&other));
        assert_eq!(edit(other, al), Some(text.into()));
        // The name gains a link, or loses it.
        assert_eq!(edit(al, &[]), Some(text.into()));
        assert_eq!(edit(&[], al), Some(text.into()));
        assert_eq!(edit(al, al), None);
        // Somebody picked and deleted again is not in the message.
        assert_eq!(edit(&[al[0].clone(), bo.clone()], al), None);
        assert_eq!(edit(&[bo, al[0].clone()], al), None);
    }

    #[test]
    fn pin_needs_permission_and_stays_out_of_threads() {
        let ItemKind::Event(mut event) = event("e", false, false).kind else {
            unreachable!()
        };
        let member = RoomPermissions::default();
        assert!(!Available::for_event(&event, member, false).pin);
        let moderator = RoomPermissions {
            can_pin: true,
            ..member
        };
        let actions = Available::for_event(&event, moderator, false);
        assert!(actions.pin && actions.any() && !actions.pinned);
        assert!(!Available::for_event(&event, moderator, true).pin);
        event.content = EventContent::Redacted { reason: None };
        assert!(!Available::for_event(&event, moderator, false).pin);
    }
}
