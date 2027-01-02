//! View-model logic for the timeline: pure functions and small state machines,
//! kept apart from GPUI so they can be unit-tested.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use web_time::{Duration, Instant};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

use crate::send_later_model::days_between;
use diddy_core::settings::{MessageLayout, MessageSpacing};
use diddy_core::{
    EncryptionPlaces, EventContent, EventItem, ItemKind, ReplyState, TimelineDiff, TimelineFilter,
    TimelineItem, TrustWarning, UserRef,
};

use crate::media_model::IMAGE_MAX;

/// Messages of one sender closer together than this share a header.
pub const GROUP_WINDOW_MS: u64 = 5 * 60 * 1000;

/// Other users' avatars shown on one event before collapsing into "+n".
pub const MAX_RECEIPT_AVATARS: usize = 3;

/// Rows kept above a message that was jumped to, so it does not stick to the
/// top edge.
pub const ROWS_ABOVE_JUMP: usize = 2;

/// The row to scroll to the top when jumping to row `target_ix`.
pub fn jump_offset(target_ix: usize) -> usize {
    target_ix.saturating_sub(ROWS_ABOVE_JUMP)
}

/// Whether newer messages should load into a timeline opened at an event:
/// when `within` rows or fewer of the `len` loaded are below the viewport,
/// whose rows end at `visible_end`.
pub fn wants_newer_page(visible_end: usize, len: usize, within: usize) -> bool {
    visible_end.saturating_add(within) >= len
}

/// How the list's row bookkeeping must change after a diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowChange {
    /// The rows in `range` were replaced by `count` new rows.
    Splice { range: Range<usize>, count: usize },
    /// The row at this index changed in place.
    Update(usize),
}

/// Whether `change`, which left `len` rows, put new ones after all others.
pub fn adds_at_end(change: &RowChange, len: usize) -> bool {
    matches!(change, RowChange::Splice { range, count }
        if *count > range.len() && range.start + count == len)
}

/// Whether `change` took rows away, as when a room starts again after a gap in its messages.
pub fn replaces_rows(change: &RowChange) -> bool {
    matches!(change, RowChange::Splice { range, .. } if !range.is_empty())
}

/// Keep every positional edit at its original boundary. Only adjacent prepends,
/// and inserts that each go right below the one before, can share a splice. A
/// page of history comes as such inserts, one for each message.
pub(crate) fn diff_groups(diffs: &[TimelineDiff]) -> impl Iterator<Item = &[TimelineDiff]> {
    diffs.chunk_by(|a, b| match (a, b) {
        (TimelineDiff::PushFront(_), TimelineDiff::PushFront(_)) => true,
        (TimelineDiff::Insert { index: a, .. }, TimelineDiff::Insert { index: b, .. }) => {
            a.checked_add(1) == Some(*b)
        }
        _ => false,
    })
}

/// Apply one group from [`diff_groups`]. The last prepend becomes row zero,
/// inserts keep their order.
fn apply_group(items: &mut Vec<TimelineItem>, group: &[TimelineDiff]) -> Option<RowChange> {
    if let [diff] = group {
        return apply_diff(items, diff.clone());
    }
    let rows = group.iter().map(|diff| match diff {
        TimelineDiff::PushFront(item) | TimelineDiff::Insert { item, .. } => item.clone(),
        _ => unreachable!("only prepends and inserts are grouped"),
    });
    let at = match group.first()? {
        TimelineDiff::Insert { index, .. } => {
            // Past the end, each of them would be clamped to the end in turn.
            let at = (*index).min(items.len());
            items.splice(at..at, rows);
            at
        }
        _ => {
            items.splice(0..0, rows.rev());
            0
        }
    };
    Some(RowChange::Splice {
        range: at..at,
        count: group.len(),
    })
}

/// Applies `diff` to `items` and says which rows of the list changed. Indices
/// outside the vector are clamped instead of panicking, since a bad diff must
/// not take the UI down.
pub fn apply_diff(items: &mut Vec<TimelineItem>, diff: TimelineDiff) -> Option<RowChange> {
    let len = items.len();
    match diff {
        TimelineDiff::Append(values) => {
            let count = values.len();
            items.extend(values);
            Some(RowChange::Splice {
                range: len..len,
                count,
            })
        }
        TimelineDiff::Clear => {
            items.clear();
            Some(RowChange::Splice {
                range: 0..len,
                count: 0,
            })
        }
        TimelineDiff::PushFront(item) => {
            items.insert(0, item);
            Some(RowChange::Splice {
                range: 0..0,
                count: 1,
            })
        }
        TimelineDiff::PushBack(item) => {
            items.push(item);
            Some(RowChange::Splice {
                range: len..len,
                count: 1,
            })
        }
        TimelineDiff::PopFront => {
            if items.is_empty() {
                return None;
            }
            items.remove(0);
            Some(RowChange::Splice {
                range: 0..1,
                count: 0,
            })
        }
        TimelineDiff::PopBack => {
            items.pop()?;
            Some(RowChange::Splice {
                range: len - 1..len,
                count: 0,
            })
        }
        TimelineDiff::Insert { index, item } => {
            let index = index.min(len);
            items.insert(index, item);
            Some(RowChange::Splice {
                range: index..index,
                count: 1,
            })
        }
        TimelineDiff::Set { index, item } => {
            *items.get_mut(index)? = item;
            Some(RowChange::Update(index))
        }
        TimelineDiff::Remove { index } => {
            if index >= len {
                return None;
            }
            items.remove(index);
            Some(RowChange::Splice {
                range: index..index + 1,
                count: 0,
            })
        }
        TimelineDiff::Truncate { length } => {
            if length >= len {
                return None;
            }
            items.truncate(length);
            Some(RowChange::Splice {
                range: length..len,
                count: 0,
            })
        }
        TimelineDiff::Reset(values) => {
            let count = values.len();
            *items = values;
            Some(RowChange::Splice {
                range: 0..len,
                count,
            })
        }
    }
}

/// Rows next to a change whose header or spacing may now look different, e.g.
/// the message after a newly inserted one that is no longer a group start.
pub fn neighbours(change: &RowChange, new_len: usize) -> Range<usize> {
    let (start, end) = match change {
        RowChange::Splice { range, count } => (range.start, range.start + count),
        RowChange::Update(index) => (*index, *index + 1),
    };
    start.saturating_sub(1)..(end + 1).min(new_len)
}

/// Whether the row at `ix` is drawn. Events the settings hide take no space,
/// a date divider only shows above a drawn event of its day, and the SDK's
/// read marker never: the "New Messages" line is part of the row of the first
/// unread message, see [`crate::unread_line_model`].
pub fn is_shown(items: &[TimelineItem], ix: usize, filter: &TimelineFilter) -> bool {
    match items.get(ix).map(|item| &item.kind) {
        Some(ItemKind::Event(event)) => filter.shows(event),
        Some(ItemKind::DateDivider { .. }) => items[ix + 1..]
            .iter()
            .take_while(|item| !matches!(item.kind, ItemKind::DateDivider { .. }))
            .any(|item| matches!(&item.kind, ItemKind::Event(event) if filter.shows(event))),
        Some(ItemKind::ReadMarker) | None => false,
        Some(ItemKind::TimelineStart) => true,
    }
}

/// Lookups over a timeline's items, kept in sync with [`apply_diff`] and
/// snapshots so rendering never scans all rows per message.
#[derive(Debug, Default, PartialEq)]
pub struct TimelineIndex {
    event_index: HashMap<String, usize>,
    sender_names: HashMap<String, String>,
    reply_senders: HashSet<String>,
    /// The loaded replies of each thread, by the event id of its root.
    threads: HashMap<String, LoadedThread>,
    encryption: EncryptionPlaces,
}

/// People shown on the line under a message that started a thread.
pub const THREAD_PEOPLE: usize = 3;

/// What the loaded messages say about a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LoadedThread {
    replies: u32,
    /// Who replied last, the latest at the end; at most [`THREAD_PEOPLE`].
    people: Vec<UserRef>,
    last_ms: u64,
}

impl LoadedThread {
    fn add(&mut self, sender: &UserRef, sent_ms: u64) {
        self.replies += 1;
        self.last_ms = self.last_ms.max(sent_ms);
        self.people.retain(|user| user.id != sender.id);
        self.people.push(sender.clone());
        if self.people.len() > THREAD_PEOPLE {
            self.people.remove(0);
        }
    }
}

/// The line under a message that started a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadLine {
    pub replies: u32,
    /// Who replied last, the latest at the end.
    pub people: Vec<UserRef>,
    /// When the last reply was sent, if known.
    pub last_ms: Option<u64>,
}

/// All that a [`TimelineIndex`] reads of a row. Rows that are equal here are the
/// same to it, whatever else changed: receipts, reactions, the text.
#[derive(PartialEq)]
struct Indexed<'a> {
    event_id: Option<&'a str>,
    sender_id: &'a str,
    sender_name: &'a str,
    quoted_sender: Option<&'a str>,
    /// The thread this is a reply in, who sent it and when.
    thread_reply: Option<(&'a str, &'a UserRef, u64)>,
    turns_on_encryption: bool,
    /// Lost by an edit, which has its own encryption.
    encrypted: bool,
}

impl<'a> Indexed<'a> {
    /// `None` for rows that are no event: the index has nothing of them.
    fn of(item: &'a TimelineItem) -> Option<Self> {
        let ItemKind::Event(event) = &item.kind else {
            return None;
        };
        let quoted = event.relations.in_reply_to.as_ref();
        let quoted_sender = quoted.and_then(|reply| match &reply.state {
            ReplyState::Ready { sender_id, .. } => Some(sender_id.as_str()),
            ReplyState::Loading | ReplyState::Unavailable => None,
        });
        let thread_reply = match &event.relations.thread_root {
            Some(root) if !matches!(event.content, EventContent::Redacted { .. }) => {
                Some((root.as_str(), &event.sender, event.timestamp_ms))
            }
            _ => None,
        };
        Some(Self {
            event_id: event.event_id.as_deref(),
            sender_id: &event.sender.id,
            sender_name: &event.sender.name,
            quoted_sender,
            thread_reply,
            turns_on_encryption: event.turns_on_encryption,
            encrypted: event.encrypted,
        })
    }

    /// Whether reading this row again leaves nothing behind of `old`, which was
    /// in its place. Replies are counted, so they cannot be read twice.
    fn covers(&self, old: &Self) -> bool {
        self.sender_id == old.sender_id
            && (old.event_id.is_none() || self.event_id == old.event_id)
            && (old.quoted_sender.is_none() || self.quoted_sender == old.quoted_sender)
            && self.thread_reply == old.thread_reply
            && (!old.turns_on_encryption || self.turns_on_encryption)
    }
}

/// What the changes of one batch leave to do for a [`TimelineIndex`]. Collected
/// rather than done one by one: a page of history is over a hundred changes, and
/// each makes the index read the rows below it again.
#[derive(Debug, Default)]
pub struct IndexBatch {
    /// The first row that changed for the index or moved.
    from: Option<usize>,
    /// How many rows at the end are new to the index.
    added: usize,
    /// Something in the index may be gone from the timeline, or a reply came
    /// between those already counted.
    rebuild: bool,
}

impl IndexBatch {
    /// Applies one group from [`diff_groups`] to `items`, and takes note of what
    /// it changes for the index.
    pub(crate) fn apply(
        &mut self,
        items: &mut Vec<TimelineItem>,
        group: &[TimelineDiff],
    ) -> Option<RowChange> {
        if self.rebuild {
            return apply_group(items, group);
        }
        // Only the rows above this one are in the index.
        let known = items.len() - self.added;
        let loses = match group {
            [TimelineDiff::Set { index, item }] => {
                let old = Indexed::of(items.get(*index)?);
                let new = Indexed::of(item);
                if old == new {
                    return apply_group(items, group);
                }
                match (old, new) {
                    (Some(old), Some(new)) => !new.covers(&old),
                    (Some(_), None) => true,
                    (None, new) => new.is_some_and(|new| new.thread_reply.is_some()),
                }
            }
            [TimelineDiff::Remove { index }] => Indexed::of(items.get(*index)?).is_some(),
            [
                TimelineDiff::PopFront
                | TimelineDiff::PopBack
                | TimelineDiff::Truncate { .. }
                | TimelineDiff::Clear
                | TimelineDiff::Reset(_),
            ] => true,
            _ => false,
        };
        let change = apply_group(items, group)?;
        let (range, count) = match &change {
            RowChange::Splice { range, count } => (range.clone(), *count),
            RowChange::Update(ix) => (*ix..*ix + 1, 1),
        };
        if range.start >= known {
            self.added = self.added - range.len() + count;
        } else {
            let replies = range.is_empty()
                && items[range.start..range.start + count]
                    .iter()
                    .any(|item| Indexed::of(item).is_some_and(|row| row.thread_reply.is_some()));
            self.rebuild = loses || replies;
        }
        self.from = Some(self.from.map_or(range.start, |from| from.min(range.start)));
        Some(change)
    }
}

#[cfg(test)]
thread_local! {
    /// How often this thread has read a whole timeline into an index.
    static REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl TimelineIndex {
    pub fn clear(&mut self) {
        self.event_index.clear();
        self.sender_names.clear();
        self.reply_senders.clear();
        self.threads.clear();
        self.encryption = EncryptionPlaces::default();
    }

    pub fn rebuild(&mut self, items: &[TimelineItem]) {
        #[cfg(test)]
        REBUILDS.set(REBUILDS.get() + 1);
        self.clear();
        self.index_range(items, 0, 0);
    }

    /// Brings the index up to date once the changes of `batch` are all applied to
    /// `items`. Reads the rows from the first changed one on, or all of them where
    /// the index may hold something that is gone.
    pub fn update(&mut self, items: &[TimelineItem], batch: IndexBatch) {
        if batch.rebuild {
            self.rebuild(items);
        } else if let Some(from) = batch.from {
            self.index_range(items, from, items.len() - batch.added);
        }
    }

    /// Reads the rows from `start` on. The thread replies above `replies_from` are
    /// counted already.
    fn index_range(&mut self, items: &[TimelineItem], start: usize, replies_from: usize) {
        let mut previous_sender = None;
        self.encryption.forget_from(start);
        for (ix, item) in items.iter().enumerate().skip(start) {
            let Some(row) = Indexed::of(item) else {
                continue;
            };
            self.encryption
                .read(ix, row.turns_on_encryption, row.encrypted);
            if let Some(id) = row.event_id {
                self.event_index.insert(id.to_owned(), ix);
            }
            // Consecutive messages often share a sender. A name change
            // still has to replace the earlier name in timeline order.
            let sender = (row.sender_id, row.sender_name);
            if previous_sender != Some(sender) {
                self.sender_names
                    .insert(sender.0.to_owned(), sender.1.to_owned());
                previous_sender = Some(sender);
            }
            if let Some(sender_id) = row.quoted_sender {
                self.reply_senders.insert(sender_id.to_owned());
            }
            if let Some((root, sender, sent_ms)) = row.thread_reply
                && ix >= replies_from
            {
                self.threads
                    .entry(root.to_owned())
                    .or_default()
                    .add(sender, sent_ms);
            }
        }
    }

    /// [`diddy_core::warning_at`] for the `items` this is the index of, without
    /// reading through them.
    pub fn warning_at(&self, items: &[TimelineItem], ix: usize) -> Option<TrustWarning> {
        self.encryption.warning_at(items, ix)
    }

    pub fn event_at(&self, event_id: &str) -> Option<usize> {
        self.event_index.get(event_id).copied()
    }

    /// The name `user_id` goes by in the loaded timeline: that of their newest
    /// message.
    pub fn sender_name(&self, user_id: &str) -> Option<&str> {
        self.sender_names.get(user_id).map(String::as_str)
    }

    /// Whether a row shows `user_id` as the sender of its message or of the
    /// one it replies to.
    pub fn shows_sender(&self, user_id: &str) -> bool {
        self.sender_names.contains_key(user_id) || self.reply_senders.contains(user_id)
    }

    /// The line under `event` if it started a thread: what the server says
    /// about the thread together with the replies that are loaded, which may
    /// be newer.
    pub fn thread_line(&self, event: &EventItem) -> Option<ThreadLine> {
        let summary = event.relations.thread_summary.as_ref();
        let loaded = event.event_id.as_ref().and_then(|id| self.threads.get(id));
        let replies = summary
            .map_or(0, |summary| summary.reply_count)
            .max(loaded.map_or(0, |thread| thread.replies));
        if replies == 0 {
            return None;
        }
        let mut thread = loaded.cloned().unwrap_or_default();
        if let Some(latest) = summary.and_then(|summary| summary.latest.as_ref())
            && latest.sent_ms > thread.last_ms
        {
            let sender = UserRef {
                id: latest.sender_id.clone(),
                name: latest.sender.clone(),
                avatar_url: latest.sender_avatar.clone(),
            };
            thread.add(&sender, latest.sent_ms);
        }
        Some(ThreadLine {
            replies,
            people: thread.people,
            last_ms: (thread.last_ms > 0).then_some(thread.last_ms),
        })
    }
}

/// The space between a message and what belongs to it: cards, reactions, the
/// line of its thread, the note that it was not sent.
pub const ATTACHMENT_GAP: f32 = 6.;

/// Widest a line of text gets, in px at 100 % text size: some 100 letters.
pub const TEXT_MEASURE: f32 = 760.;

/// The columns of a message row at a text size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Columns {
    pub avatar: f32,
    /// The avatar and the space beside it. Follow-up messages show their time
    /// of day there, so it grows with the text.
    pub gutter: f32,
    /// Time and name in the Compact layout.
    pub compact: f32,
}

/// Left and right of the messages of a phone, which go from edge to edge.
pub const PHONE_EDGE: f32 = 16.;

/// The columns for text at `scale` (1 is 100 %).
pub fn columns(scale: f32, phone: bool) -> Columns {
    // The text of a phone is larger to begin with, and a follow-up shows no time there.
    let (scale, gutter) = if phone {
        (scale / crate::phone_model::PHONE_TEXT, 46.)
    } else {
        (scale, 54.)
    };
    // Smaller text does not make people harder to recognise.
    let scale = scale.max(1.);
    Columns {
        avatar: (36. * scale).round(),
        gutter: (gutter * scale).round(),
        compact: (COMPACT_COLUMN * scale).round(),
    }
}

/// How much lower smaller text has to sit to share the baseline of the text
/// beside it, both centred on lines of one height. In px at 100 %.
pub const fn baseline_drop(large: f32, small: f32) -> f32 {
    // Half of what Inter rises above the baseline more than it falls below.
    (large - small) * 0.36
}

/// How far the action bar of a message hangs over its top edge: into the gap
/// above a group, and as little as possible over the text above a follow-up.
/// Below a header there is room for the rest of it; without one the text
/// starts at once.
pub fn action_bar_top(group_start: bool, header: bool) -> f32 {
    match (group_start, header) {
        (true, true) => -14.,
        (true, false) => -24.,
        (false, _) => -18.,
    }
}

pub fn group_gap(default_gap: f32, spacing: MessageSpacing) -> f32 {
    (default_gap + spacing.pixels() - MessageSpacing::default().pixels()).max(0.)
}

/// How high a line of a message of 15 px is, all at 100 %.
pub const fn line_height(phone: bool) -> f32 {
    if phone { 20. } else { 22. }
}

/// How wide a message of a phone is.
pub fn phone_message_width(window: f32, scale: f32) -> f32 {
    message_width(window, MessageLayout::Modern, columns(scale, true), true)
}

/// Beside the highlight of a row under the pointer, which a phone has not.
pub const ROW_MARGIN: f32 = 8.;

/// Left and right of a message row, inside its highlight.
pub fn row_sides(phone: bool) -> (f32, f32) {
    if phone {
        (PHONE_EDGE, PHONE_EDGE)
    } else {
        (12., 8.)
    }
}

/// How much of a timeline of this width is left for what a message says.
pub fn message_width(timeline: f32, layout: MessageLayout, columns: Columns, phone: bool) -> f32 {
    let (left, right) = row_sides(phone);
    let margin = if phone { 0. } else { ROW_MARGIN };
    timeline - 2. * margin - left - right - body_indent(layout, columns)
}

/// The space above and below the content of a message row. A `tinted` row (a
/// mention of me) needs some on both sides.
pub fn row_padding(group_start: bool, tinted: bool, phone: bool) -> (f32, f32) {
    match (group_start, tinted) {
        (true, false) if phone => (4., 1.),
        (false, false) if phone => (1., 1.),
        (_, true) => (4., 4.),
        (true, false) => (4., 2.),
        (false, false) => (2., 2.),
    }
}

pub const COMPACT_COLUMN: f32 = 170.;

/// How a message row is put together for the "Message Layout" setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLayout {
    /// The avatar column (Modern and Bubble). Compact has the time-and-name
    /// column instead.
    pub avatar_column: bool,
    /// The name and time above the body, on a group's first message.
    pub header_above: bool,
    /// The body in a bubble.
    pub bubble: bool,
    /// The bubble's top-left corner squared off, pointing at the avatar
    /// beside the group's first message.
    pub bubble_points: bool,
}

pub fn row_layout(layout: MessageLayout, group_start: bool) -> RowLayout {
    match layout {
        MessageLayout::Modern => RowLayout {
            avatar_column: true,
            header_above: group_start,
            bubble: false,
            bubble_points: false,
        },
        MessageLayout::Compact => RowLayout {
            avatar_column: false,
            header_above: false,
            bubble: false,
            bubble_points: false,
        },
        MessageLayout::Bubble => RowLayout {
            avatar_column: true,
            header_above: group_start,
            bubble: true,
            bubble_points: group_start,
        },
        // Which side it is on and what is in the bubble: `messenger_model`.
        MessageLayout::Messenger => RowLayout {
            avatar_column: true,
            header_above: false,
            bubble: true,
            bubble_points: group_start,
        },
    }
}

/// Whether the Bubble layout puts this message into a bubble: text, also under
/// a picture. A card or a picture on its own has a frame already.
pub fn in_bubble(event: &EventItem) -> bool {
    event.card.is_none()
        && match &event.content {
            EventContent::Media(media) => media.caption.is_some(),
            EventContent::Poll(_) => false,
            _ => true,
        }
}

/// The space left and right of what is in a bubble.
pub const BUBBLE_SIDE: f32 = 12.;

/// The mark of a message nobody vouches for, with the space beside it, at the
/// largest text.
pub const MARK_WIDTH: f32 = 42.;

/// How wide pictures and cards are at most in a message that has `room`, in a
/// bubble or not, and with a mark behind it or not.
pub fn widest_media(room: f32, bubble: bool, marked: bool) -> f32 {
    let bubble = if bubble { 2. * BUBBLE_SIDE } else { 0. };
    let mark = if marked { MARK_WIDTH } else { 0. };
    (room - bubble - mark).clamp(MEDIA_MIN, IMAGE_MAX.0)
}

/// Pictures do not get narrower than this, however little room there is.
pub const MEDIA_MIN: f32 = 48.;

/// Where a message's text starts, from the row's left padding: after the
/// avatar column, or after Compact's column and the 8 px beside it.
pub fn body_indent(layout: MessageLayout, columns: Columns) -> f32 {
    match layout {
        MessageLayout::Compact => columns.compact + 8.,
        MessageLayout::Modern | MessageLayout::Bubble => columns.gutter,
        MessageLayout::Messenger => crate::messenger_model::avatar_column(columns),
    }
}

/// The layout that fits: beside the column of times and names of Compact, a phone has no room
/// left for the messages.
pub fn fitting_layout(chosen: MessageLayout, phone: bool) -> MessageLayout {
    match chosen {
        MessageLayout::Compact if phone => MessageLayout::Modern,
        chosen => chosen,
    }
}

/// Whether the event at `ix` starts a group, i.e. shows avatar and name.
/// Only plain messages are grouped; state lines and virtual items stand alone.
/// Hidden events in between do not count, nor does the SDK's read marker,
/// which is not drawn.
pub fn is_group_start(items: &[TimelineItem], ix: usize, filter: &TimelineFilter) -> bool {
    let Some(ItemKind::Event(event)) = items.get(ix).map(|item| &item.kind) else {
        return true;
    };
    let previous = items[..ix].iter().rev().find(|item| match &item.kind {
        ItemKind::Event(event) => filter.shows(event),
        ItemKind::ReadMarker => false,
        _ => true,
    });
    let Some(ItemKind::Event(previous)) = previous.map(|item| &item.kind) else {
        return true;
    };
    let groupable = |content: &EventContent| !matches!(content, EventContent::State(_));
    // A reply, and a thread's reply with its "Thread" row, starts its own
    // group: the bend of its quote needs the sender's avatar.
    !(event.relations.in_reply_to.is_none()
        && event.relations.thread_root.is_none()
        // Under a "Thread" row this message would seem to be in the thread, too.
        && previous.relations.thread_root.is_none()
        && groupable(&event.content)
        && groupable(&previous.content)
        && previous.sender.id == event.sender.id
        && event.timestamp_ms.abs_diff(previous.timestamp_ms) <= GROUP_WINDOW_MS)
}

/// The state events a diff adds or changes.
fn state_items(diff: &TimelineDiff) -> Vec<&EventItem> {
    fn state(item: &TimelineItem) -> Option<&EventItem> {
        match &item.kind {
            ItemKind::Event(event) if matches!(event.content, EventContent::State(_)) => {
                Some(event)
            }
            _ => None,
        }
    }
    match diff {
        TimelineDiff::Append(items) | TimelineDiff::Reset(items) => {
            items.iter().filter_map(state).collect()
        }
        TimelineDiff::PushFront(item)
        | TimelineDiff::PushBack(item)
        | TimelineDiff::Insert { item, .. }
        | TimelineDiff::Set { item, .. } => state(item).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Whether `diffs` bring a state event that is new in the room, after which
/// its permissions and power tags may have changed. `items` is what the
/// timeline showed before them. State loaded with older messages, and a row
/// shown already that only changed (a read receipt moved onto it), change
/// nothing: asking the room again for them made every page of history read
/// all its members.
pub fn diffs_bring_new_state(items: &[TimelineItem], diffs: &[TimelineDiff]) -> bool {
    let candidates: Vec<&EventItem> = diffs.iter().flat_map(state_items).collect();
    if candidates.is_empty() {
        return false;
    }
    fn event(item: &TimelineItem) -> Option<&EventItem> {
        match &item.kind {
            ItemKind::Event(event) => Some(event),
            _ => None,
        }
    }
    let shown = items.iter().filter_map(event);
    let newest = shown.clone().map(|event| event.timestamp_ms).max();
    let known: std::collections::HashSet<&str> = shown
        .filter_map(|event| event.event_id.as_deref())
        .collect();
    candidates.into_iter().any(|event| {
        newest.is_none_or(|newest| event.timestamp_ms >= newest)
            && event
                .event_id
                .as_deref()
                .is_none_or(|id| !known.contains(id))
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuoteGeometry {
    pub bend_left: f32,
    pub bend_top: f32,
    pub bend_width: f32,
    pub bend_height: f32,
}

/// The bend for a quote indented by `indent` px (the avatar column) above an
/// avatar of `avatar` px, for a quote line of `line` px.
pub fn quote_geometry(indent: f32, avatar: f32, line: f32) -> QuoteGeometry {
    let left = avatar / 2. + 2.;
    QuoteGeometry {
        bend_left: left,
        bend_top: line / 2.,
        bend_width: (indent - 4. - left).max(4.),
        bend_height: line / 2. + 2.,
    }
}

/// The newest event the server knows, to point the read receipt at.
pub fn latest_event_id(items: &[TimelineItem]) -> Option<&str> {
    items.iter().rev().find_map(|item| match &item.kind {
        ItemKind::Event(event) => event.event_id.as_deref(),
        _ => None,
    })
}

/// Whether somebody sees the newest messages: they are on screen, no page is
/// over them, and the window is active or was just interacted with. An incoming
/// event in an inactive window must stay unread, and a direct interaction can
/// acknowledge the live tail even without a focus event.
pub fn is_watching(at_live_end: bool, covered: bool, engaged: bool) -> bool {
    at_live_end && !covered && engaged
}

/// Where to point the read receipt while the end is watched, unless that was
/// asked for already.
pub fn read_target<'a>(items: &'a [TimelineItem], last_requested: Option<&str>) -> Option<&'a str> {
    latest_event_id(items).filter(|id| Some(*id) != last_requested)
}

/// Receipts to show as avatars plus how many more there are.
pub fn summarise_receipts(users: &[UserRef], max: usize) -> (&[UserRef], usize) {
    let shown = users.len().min(max);
    (&users[..shown], users.len() - shown)
}

/// One piece of the typing sentence: names are bold, the glue between them not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypingPart {
    Name(String),
    Glue(String),
}

/// How many names the typing sentence spells out before "N others".
const TYPING_NAMES: usize = 3;

/// The typing sentence as parts ("**Ava** and **Leo** are typing..."), or
/// `None` if nobody is typing. From the fourth person on it counts the rest.
pub fn typing_parts(names: &[String]) -> Option<Vec<TypingPart>> {
    use TypingPart::{Glue, Name};
    let name = |ix: usize| Name(names[ix].clone());
    let glue = |text: &str| Glue(text.to_owned());
    Some(match names.len() {
        0 => return None,
        1 => vec![name(0), glue(diddy_i18n::t!(" is typing..."))],
        2 => vec![
            name(0),
            glue(diddy_i18n::t!(" and ")),
            name(1),
            glue(diddy_i18n::t!(" are typing...")),
        ],
        3 => vec![
            name(0),
            glue(", "),
            name(1),
            glue(diddy_i18n::t!(" and ")),
            name(2),
            glue(diddy_i18n::t!(" are typing...")),
        ],
        count => vec![
            name(0),
            glue(", "),
            name(1),
            glue(", "),
            name(2),
            glue(diddy_i18n::t!(" and ")),
            Name(diddy_i18n::tn!(
                "{{count}} others",
                "{{count}} others",
                count - TYPING_NAMES
            )),
            glue(diddy_i18n::t!(" are typing...")),
        ],
    })
}

#[cfg(test)]
/// The typing sentence as plain text.
pub fn typing_text(names: &[String]) -> Option<String> {
    typing_parts(names).map(|parts| {
        parts
            .into_iter()
            .map(|part| match part {
                TypingPart::Name(text) | TypingPart::Glue(text) => text,
            })
            .collect()
    })
}

/// One cycle of the typing dots.
pub const TYPING_DOTS_CYCLE: Duration = Duration::from_millis(1200);

/// How often the typing dots are drawn. Each frame of theirs draws the room
/// view again, so they must not ask for every display frame (60 to 144 a
/// second); at this rate a dot's opacity moves by 0.125 per frame at most,
/// keeping a gentle pulse without pegging the CPU while someone types.
pub const TYPING_DOTS_FPS: f32 = 8.;

/// Opacity of typing dot `index` (0 to 2) at `phase` (0 to 1) of the animation:
/// each dot fades to 40 % and back, 0.2 s after the one before.
pub fn typing_dot_opacity(phase: f32, index: usize) -> f32 {
    // 1.2 s per cycle (0.6 s there, 0.6 s back), 0.2 s of that between dots.
    let shifted = (phase - index as f32 * (0.2 / 1.2)).rem_euclid(1.);
    let t = if shifted < 0.5 {
        shifted * 2.
    } else {
        2. - shifted * 2.
    };
    1. - 0.6 * t
}

pub const TYPING_PILL_RISE: Duration = Duration::from_millis(160);

/// Height of the typing pill in px.
pub const TYPING_PILL_HEIGHT: f32 = 24.;

/// Widest the composer column gets, in px; the typing pill sits in the same
/// centred column so that it starts at the composer's left edge.
pub const COMPOSER_COLUMN_WIDTH: f32 = 900.;

pub fn css_ease(t: f32) -> f32 {
    const X1: f32 = 0.25;
    const Y1: f32 = 0.1;
    const X2: f32 = 0.25;
    const Y2: f32 = 1.;
    let bezier = |p1: f32, p2: f32, s: f32| {
        let inv = 1. - s;
        3. * inv * inv * s * p1 + 3. * inv * s * s * p2 + s * s * s
    };
    let t = t.clamp(0., 1.);
    // x(s) rises monotonically, so halving finds the s that gives x = t.
    let (mut low, mut high) = (0f32, 1f32);
    for _ in 0..24 {
        let mid = (low + high) / 2.;
        if bezier(X1, X2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    bezier(Y1, Y2, (low + high) / 2.)
}

/// The typing pill at `progress` (0 to 1, eased) of its slide-up: its opacity
/// and how far below its place it still sits, in px. It starts transparent
/// half its height down and ends opaque in place.
pub fn typing_pill_rise(progress: f32) -> (f32, f32) {
    let progress = progress.clamp(0., 1.);
    (progress, TYPING_PILL_HEIGHT / 2. * (1. - progress))
}

/// Fill the initial viewport in rooms and threads. Stop at the 25th event
/// even when a long history is already loaded.
pub fn needs_more_history(items: &[TimelineItem]) -> bool {
    const MIN_EVENTS_ON_OPEN: usize = 25;
    items
        .iter()
        .filter(|item| matches!(item.kind, ItemKind::Event(_)))
        .nth(MIN_EVENTS_ON_OPEN - 1)
        .is_none()
}

/// Whether the typing pill shows: somebody types and the pill was not
/// dismissed for exactly these people. Dismissing hides it until the set of
/// typing users changes.
pub fn typing_visible(typing: &[String], dismissed: Option<&[String]>) -> bool {
    !typing.is_empty() && dismissed != Some(typing)
}

/// Whether times are shown on a 24-hour clock (the setting; the previous
/// client defaults to 12 hours). Set from the settings by [`set_24_hour_clock`].
static HOUR24: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The user's date format (day.js tokens), set from the settings.
static DATE_FORMAT: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

pub fn set_date_format(pattern: &str) {
    if let Ok(mut format) = DATE_FORMAT.write() {
        pattern.clone_into(&mut format);
    }
}

fn date_format() -> String {
    match DATE_FORMAT.read() {
        Ok(format) if !format.is_empty() => format.clone(),
        _ => diddy_core::settings::DATE_FORMAT_DEFAULT.to_owned(),
    }
}

pub fn set_24_hour_clock(on: bool) {
    HOUR24.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Local time of day: `9:05 AM`, or `09:05` on a 24-hour clock.
pub fn clock_label(time: &ZonedDateTime) -> String {
    clock_label_with(time, HOUR24.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn clock_label_with(time: &ZonedDateTime, hour24: bool) -> String {
    if hour24 {
        time.strftime("%H:%M").to_string()
    } else {
        time.strftime("%-I:%M %p").to_string()
    }
}

pub fn day_label(date: Date, today: Date) -> String {
    match days_between(date, today) {
        0 => diddy_i18n::t!("Today").to_owned(),
        1 => diddy_i18n::t!("Yesterday").to_owned(),
        _ => {
            let (year, month, day) = parts(date);
            diddy_core::dates::long_date(year, month, day)
        }
    }
}

/// The year, month and day of a date.
pub(crate) fn parts(date: Date) -> (i32, u32, u32) {
    (
        i32::from(date.year()),
        u32::from(date.month().unsigned_abs()),
        u32::from(date.day().unsigned_abs()),
    )
}

/// The day of the week of a date, 0 for Sunday.
pub(crate) fn weekday(date: Date) -> u32 {
    u32::from(date.weekday().to_sunday_zero_offset().unsigned_abs())
}

/// The date of this moment here.
pub(crate) fn today() -> Date {
    ZonedDateTime::now().date()
}

/// The date as the user's date format writes it (default `D MMM YYYY`).
pub fn short_date_label(date: Date, pattern: &str) -> String {
    let (year, month, day) = parts(date);
    diddy_core::settings::format_date(pattern, year, month, day, weekday(date))
}

/// The time next to a sender's name: just the clock for today, "Yesterday
/// 9:43 AM" for yesterday and "5 Dec 2026 9:43 AM" for older messages.
pub fn header_time_label(
    time: &ZonedDateTime,
    today: Date,
    hour24: bool,
    date_format: &str,
) -> String {
    let clock = clock_label_with(time, hour24);
    let date = time.date();
    match days_between(date, today) {
        0 => clock,
        1 => diddy_i18n::t!("Yesterday {{clock}}", clock = clock).to_owned(),
        _ => format!("{} {clock}", short_date_label(date, date_format)),
    }
}

/// The tooltip of a header time: the full date, then the time with seconds.
pub fn full_time_label(time: &ZonedDateTime, hour24: bool, date_format: &str) -> String {
    let seconds = if hour24 { "%H:%M:%S" } else { "%-I:%M:%S %p" };
    format!(
        "{}\n{}",
        short_date_label(time.date(), date_format),
        time.strftime(seconds)
    )
}

/// A millisecond timestamp in the zone `tz`; `None` past what `jiff` counts, near the end of
/// the year 9999. Whoever sends an event picks its timestamp: every time that comes from an
/// event or another remote source goes through here.
pub fn time_in(timestamp_ms: u64, tz: &TimeZone) -> Option<ZonedDateTime> {
    let millisecond = i64::try_from(timestamp_ms).ok()?;
    Some(
        Timestamp::from_millisecond(millisecond)
            .ok()?
            .to_zoned_datetime(tz.clone()),
    )
}

fn local_time(timestamp_ms: u64) -> Option<ZonedDateTime> {
    time_in(timestamp_ms, &TimeZone::system())
}

pub fn local_clock_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| clock_label(&time))
}

/// The date of a moment, in the user's date format.
pub fn local_date_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| {
        short_date_label(time.date(), &date_format())
    })
}

/// The header time of a message: see [`header_time_label`].
pub fn local_header_time_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| {
        header_time_label(
            &time,
            today(),
            HOUR24.load(std::sync::atomic::Ordering::Relaxed),
            &date_format(),
        )
    })
}

/// The tooltip of a header time: see [`full_time_label`].
pub fn local_full_time_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| {
        full_time_label(
            &time,
            HOUR24.load(std::sync::atomic::Ordering::Relaxed),
            &date_format(),
        )
    })
}

/// Clock, date and language settings snapshotted once per render pass so row rendering
/// does not ask for today's date or lock `DATE_FORMAT` for every message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeContext {
    today: Date,
    hour24: bool,
    date_format: String,
    /// "Today" and the month names are in this language.
    language: String,
}

impl TimeContext {
    pub fn now() -> Self {
        Self {
            today: today(),
            hour24: HOUR24.load(std::sync::atomic::Ordering::Relaxed),
            date_format: date_format(),
            language: diddy_i18n::active_language(),
        }
    }

    pub fn header_time_label(&self, timestamp_ms: u64) -> String {
        local_time(timestamp_ms).map_or_else(String::new, |time| {
            header_time_label(&time, self.today, self.hour24, &self.date_format)
        })
    }

    pub fn clock_label(&self, timestamp_ms: u64) -> String {
        local_time(timestamp_ms)
            .map_or_else(String::new, |time| clock_label_with(&time, self.hour24))
    }

    pub fn day_label(&self, timestamp_ms: u64) -> String {
        local_time(timestamp_ms).map_or_else(String::new, |time| day_label(time.date(), self.today))
    }
}

/// Formatted timestamp labels for a view, cleared automatically when the date,
/// clock mode, date format or language changes.
#[derive(Debug, Default)]
pub struct TimeLabelCache<S> {
    context: Option<TimeContext>,
    headers: HashMap<u64, S>,
    clocks: HashMap<u64, S>,
    days: HashMap<u64, S>,
}

/// Upper bound per timestamp map so scrolling thousands of messages does not
/// grow label caches without bound.
const MAX_TIME_LABELS: usize = 1024;

impl<S: Clone + From<String>> TimeLabelCache<S> {
    pub fn clear(&mut self) {
        self.headers.clear();
        self.headers.shrink_to_fit();
        self.clocks.clear();
        self.clocks.shrink_to_fit();
        self.days.clear();
        self.days.shrink_to_fit();
    }

    /// Snapshots today's date and the clock, date and language settings once for a frame,
    /// discarding cached labels if any of them changed.
    pub fn sync(&mut self, context: TimeContext) {
        if self.context.as_ref() != Some(&context) {
            self.clear();
            self.context = Some(context);
        }
    }

    fn label(
        context: &mut Option<TimeContext>,
        cache: &mut HashMap<u64, S>,
        timestamp_ms: u64,
        format: fn(&TimeContext, u64) -> String,
    ) -> S {
        if let Some(label) = cache.get(&timestamp_ms) {
            return label.clone();
        }
        if cache.len() >= MAX_TIME_LABELS {
            cache.clear();
        }
        let label = S::from(format(
            context.get_or_insert_with(TimeContext::now),
            timestamp_ms,
        ));
        cache.insert(timestamp_ms, label.clone());
        label
    }

    pub fn header_label(&mut self, timestamp_ms: u64) -> S {
        Self::label(
            &mut self.context,
            &mut self.headers,
            timestamp_ms,
            TimeContext::header_time_label,
        )
    }

    /// Only the time of day, for where the date does not fit.
    pub fn clock_label(&mut self, timestamp_ms: u64) -> S {
        Self::label(
            &mut self.context,
            &mut self.clocks,
            timestamp_ms,
            TimeContext::clock_label,
        )
    }

    pub fn day_label(&mut self, timestamp_ms: u64) -> S {
        Self::label(
            &mut self.context,
            &mut self.days,
            timestamp_ms,
            TimeContext::day_label,
        )
    }
}

pub fn local_day_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| day_label(time.date(), today()))
}

/// How often "typing" is renewed while the user keeps typing. Shorter than the
/// 4 s the server keeps a notice alive.
pub const TYPING_RENEW: Duration = Duration::from_secs(3);

/// How long after the last keystroke the notice is withdrawn.
pub const TYPING_IDLE: Duration = Duration::from_secs(4);

/// Decides when to tell the room that the user started or stopped typing.
#[derive(Debug, Default)]
pub struct TypingNotifier {
    active: Option<ActiveNotice>,
}

#[derive(Debug)]
struct ActiveNotice {
    room: String,
    last_sent: Instant,
}

impl TypingNotifier {
    /// The composer changed. Returns `(room, typing)` notices to send, in order.
    pub fn input(&mut self, room: &str, has_text: bool, now: Instant) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        if self.active.as_ref().is_some_and(|a| a.room != room)
            && let Some(old) = self.stop()
        {
            out.push(old);
        }
        if !has_text {
            out.extend(self.stop());
        } else if self
            .active
            .as_ref()
            .is_none_or(|a| now.duration_since(a.last_sent) >= TYPING_RENEW)
        {
            self.active = Some(ActiveNotice {
                room: room.to_owned(),
                last_sent: now,
            });
            out.push((room.to_owned(), true));
        }
        out
    }

    /// Ends the current notice, if any (message sent, idle, room switched).
    pub fn stop(&mut self) -> Option<(String, bool)> {
        self.active.take().map(|a| (a.room, false))
    }

    pub fn room(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.room.as_str())
    }
}

/// What failed to load in a timeline (the room's or a thread's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadFailure {
    /// The messages did not open at all.
    Open,
    /// Older messages did not come.
    History,
    /// Newer messages did not come, in a room that shows those around an event.
    Newer,
    /// The message one jumped to, or those around it, did not come.
    Message,
}

/// The line shown, with a Retry button, where loading failed instead of a
/// spinner that never ends or a scroll that just stops.
pub fn load_failure_text(failure: LoadFailure, thread: bool) -> &'static str {
    match (failure, thread) {
        (LoadFailure::Open, false) => diddy_i18n::t!("Could not load this room."),
        (LoadFailure::Open, true) => diddy_i18n::t!("Could not load this thread."),
        (LoadFailure::History, false) => diddy_i18n::t!("Could not load older messages."),
        (LoadFailure::History, true) => diddy_i18n::t!("Could not load older replies."),
        (LoadFailure::Newer, _) => diddy_i18n::t!("Could not load newer messages."),
        (LoadFailure::Message, _) => diddy_i18n::t!("Could not load the message."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::{TrustReason, TrustSeverity};

    #[test]
    fn timeline_index_matches_linear_scans_across_diffs() {
        let make = |id: &str, sender_id: &str, sender_name: &str, reply_sender: Option<&str>| {
            let mut event = EventItem {
                event_id: Some(id.into()),
                transaction_id: None,
                sender: UserRef {
                    id: sender_id.into(),
                    name: sender_name.into(),
                    avatar_url: None,
                },
                timestamp_ms: 1000,
                content: EventContent::Message {
                    style: diddy_core::MessageStyle::Text,
                    body: id.into(),
                    formatted_html: None,
                    edited: false,
                },
                is_own: false,
                is_state: false,
                mentions_me: false,
                send_state: diddy_core::SendState::Sent,
                relations: diddy_core::MessageRelations {
                    in_reply_to: reply_sender.map(|who| diddy_core::ReplyPreview {
                        elsewhere: None,
                        event_id: "$parent".into(),
                        state: ReplyState::Ready {
                            sender: "Parent".into(),
                            sender_id: who.into(),
                            sender_avatar: None,
                            snippet: "hi".into(),
                            sent_ms: 0,
                            trust: None,
                        },
                    }),
                    ..Default::default()
                },
                read_receipts: Vec::new(),
                category: Default::default(),
                card: None,
                card_action: false,
                trust: None,
                turns_on_encryption: false,
                encrypted: false,
            };
            let _ = &mut event;
            TimelineItem {
                id: id.into(),
                kind: ItemKind::Event(event),
            }
        };

        let mut items = vec![
            make("$1", "@a:x", "Old Alice", None),
            TimelineItem {
                id: "marker".into(),
                kind: ItemKind::ReadMarker,
            },
            make("$2", "@a:x", "New Alice", Some("@c:x")),
        ];
        let mut index = TimelineIndex::default();
        index.rebuild(&items);
        assert_eq!(index.event_at("$1"), Some(0));
        assert_eq!(index.event_at("$2"), Some(2));
        assert_eq!(index.sender_name("@a:x"), Some("New Alice"));
        assert!(index.shows_sender("@a:x"));
        assert!(index.shows_sender("@c:x"));
        assert!(!index.shows_sender("@b:x"));

        // Incremental tail append updates sender name and event index.
        let mut batch = IndexBatch::default();
        let latest = make("$3", "@a:x", "Latest Alice", None);
        batch.apply(&mut items, &[TimelineDiff::PushBack(latest)]);
        index.update(&items, batch);
        assert_eq!(index.event_at("$3"), Some(3));
        assert_eq!(index.sender_name("@a:x"), Some("Latest Alice"));

        // Removal shifts indices.
        let mut batch = IndexBatch::default();
        batch.apply(&mut items, &[TimelineDiff::Remove { index: 1 }]);
        index.update(&items, batch);
        assert_eq!(index.event_at("$2"), Some(1));
        assert_eq!(index.event_at("$3"), Some(2));
    }

    #[test]
    fn time_label_cache_invalidates_when_format_or_day_changes() {
        let mut cache: TimeLabelCache<String> = TimeLabelCache::default();
        let day1 = date(2026, 12, 20);
        let day2 = date(2026, 12, 21);
        let ts = 1_700_000_000_000;

        cache.sync(TimeContext {
            today: day1,
            hour24: false,
            date_format: "D MMM YYYY".into(),
            language: "en".into(),
        });
        let label_12h = cache.header_label(ts);
        assert_eq!(cache.header_label(ts), label_12h);

        cache.sync(TimeContext {
            today: day1,
            hour24: true,
            date_format: "D MMM YYYY".into(),
            language: "en".into(),
        });
        let label_24h = cache.header_label(ts);
        assert_ne!(label_12h, label_24h);

        cache.sync(TimeContext {
            today: day2,
            hour24: true,
            date_format: "YYYY-MM-DD".into(),
            language: "en".into(),
        });
        assert_ne!(cache.header_label(ts), label_24h);
    }

    #[test]
    fn time_label_cache_invalidates_when_the_language_changes() {
        let context = |language: &str| TimeContext {
            today: date(2026, 12, 20),
            hour24: true,
            date_format: "D MMM YYYY".into(),
            language: language.into(),
        };
        let mut cache: TimeLabelCache<String> = TimeLabelCache::default();
        cache.sync(context("en"));
        cache.days.insert(1, "Today".into());
        cache.headers.insert(1, "Today at 12:00".into());
        cache.sync(context("en"));
        assert_eq!(cache.day_label(1), "Today");
        cache.sync(context("de"));
        assert!(cache.days.is_empty() && cache.headers.is_empty());
    }

    #[test]
    fn each_message_layout_has_its_parts() {
        let modern = row_layout(MessageLayout::Modern, true);
        assert!(modern.avatar_column && modern.header_above && !modern.bubble);
        assert!(!row_layout(MessageLayout::Modern, false).header_above);

        let compact = row_layout(MessageLayout::Compact, true);
        assert!(!compact.avatar_column && !compact.header_above && !compact.bubble);

        let bubble = row_layout(MessageLayout::Bubble, true);
        assert!(bubble.avatar_column && bubble.header_above);
        assert!(bubble.bubble && bubble.bubble_points);
        let follow_up = row_layout(MessageLayout::Bubble, false);
        assert!(follow_up.bubble && !follow_up.bubble_points && !follow_up.header_above);

        // The name and the time are in the bubble.
        let messenger = row_layout(MessageLayout::Messenger, true);
        assert!(messenger.bubble && messenger.bubble_points && !messenger.header_above);
        assert_eq!(
            fitting_layout(MessageLayout::Messenger, true),
            MessageLayout::Messenger
        );
    }

    #[test]
    fn follow_ups_sit_closer_than_groups() {
        let (group, _) = row_padding(true, false, false);
        let (follow_up, below) = row_padding(false, false, false);
        assert!(follow_up + below < group + below + group_gap(12., MessageSpacing::default()));
        // The action bar reaches into the gap above a group, not over its text.
        let gap = group_gap(12., MessageSpacing::default());
        assert!(-action_bar_top(true, true) <= gap + below);
        assert!(action_bar_top(true, false) < action_bar_top(false, false));
        assert_eq!(
            action_bar_top(false, true),
            action_bar_top(false, false),
            "follow-ups have no header"
        );
    }

    #[test]
    fn compact_text_starts_after_its_column() {
        let columns = columns(1., false);
        assert_eq!(body_indent(MessageLayout::Modern, columns), 54.);
        assert_eq!(body_indent(MessageLayout::Bubble, columns), 54.);
        assert_eq!(
            body_indent(MessageLayout::Compact, columns),
            COMPACT_COLUMN + 8.
        );
    }

    #[test]
    fn the_text_of_a_phone_starts_on_its_grid() {
        let at_100 = f32::from(crate::phone_model::text_scale(100, true)) / 100.;
        let columns_100 = columns(at_100, true);
        assert_eq!(columns_100.avatar, 36.);
        assert_eq!(PHONE_EDGE + columns_100.gutter, 62.);
        assert_eq!(phone_message_width(393., at_100), 393. - 62. - 16.);
        // Large text takes the avatar along, small text does not make it smaller.
        let large = columns(at_100 * 1.4, true);
        assert!(large.gutter > columns_100.gutter && large.avatar > 36.);
        let small = columns(at_100 * 0.8, true);
        assert_eq!(small.avatar, columns_100.avatar);
        assert_eq!(small.gutter, columns_100.gutter);
    }

    #[test]
    fn a_picture_stays_inside_its_message() {
        let bubble = 2. * BUBBLE_SIDE;
        // A phone, and a small window with the lists or a thread beside the room.
        for (timeline, phone, margin) in [(393., true, 0.), (440., false, ROW_MARGIN)] {
            for layout in [MessageLayout::Compact, MessageLayout::Bubble] {
                let columns = columns(1., phone);
                let room = message_width(timeline, layout, columns, phone);
                let (left, right) = row_sides(phone);
                let taken = 2. * margin + left + body_indent(layout, columns) + right;
                assert_eq!(room + taken, timeline);
                assert_eq!(widest_media(room, false, false), room);
                assert_eq!(widest_media(room, true, false) + bubble, room);
                assert!(widest_media(room, true, true) + bubble < room - 28.);
            }
        }
        // A large window has room for the widest one.
        assert_eq!(widest_media(900., true, true), IMAGE_MAX.0);
        // Next to nothing is left while a window is dragged.
        assert_eq!(widest_media(-10., true, true), MEDIA_MIN);
    }

    #[test]
    fn the_time_of_a_follow_up_fits_beside_its_text() {
        // 9 December 2025 and 21 December 2026, both long ago for the label.
        let days = [1_765_300_000_000, 1_797_811_680_000];
        for hour24 in [false, true] {
            let mut cache: TimeLabelCache<String> = TimeLabelCache::default();
            cache.sync(TimeContext {
                today: date(2027, 5, 1),
                hour24,
                date_format: "D MMM YYYY".into(),
                language: "en".into(),
            });
            for ts in days {
                let label = cache.clock_label(ts);
                assert!(!label.contains("202"), "no date: {label}");
                assert!(cache.header_label(ts).ends_with(&label));
            }
        }
        // "12:08 AM" at 11 px: 8 letters of at most 6.2 px on average.
        for percent in [75, 100, 120, 140, 150] {
            let scale = percent as f32 / 100.;
            assert!(
                8. * 6.2 * scale < columns(scale, false).gutter,
                "{percent} %"
            );
        }
    }

    #[test]
    fn small_text_drops_onto_the_baseline_of_large_text() {
        assert_eq!(baseline_drop(15., 15.), 0.);
        assert!((1. ..1.2).contains(&baseline_drop(15., 12.)));
    }

    #[test]
    fn message_spacing_moves_the_gap_above_a_group() {
        assert_eq!(group_gap(12., MessageSpacing::default()), 12.);
        let gaps = MessageSpacing::ALL.map(|spacing| group_gap(12., spacing));
        assert_eq!(gaps, [8., 9., 10., 12., 14., 16.]);
        assert!(gaps.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(group_gap(2., MessageSpacing::None), 0.);
    }

    #[test]
    fn jump_keeps_two_rows_above_the_target() {
        assert_eq!(jump_offset(10), 8);
        assert_eq!(jump_offset(1), 0);
        assert_eq!(jump_offset(0), 0);
    }

    #[test]
    fn newer_messages_load_near_the_end_only() {
        assert!(wants_newer_page(100, 100, 6));
        assert!(wants_newer_page(94, 100, 6));
        assert!(!wants_newer_page(93, 100, 6));
        assert!(wants_newer_page(0, 0, 6));
    }
    use diddy_core::EventCategory;
    use diddy_core::{EventItem, MessageStyle, SendState};
    use jiff::civil::date;

    fn user(name: &str) -> UserRef {
        UserRef {
            id: format!("@{name}:example.org"),
            name: name.into(),
            avatar_url: None,
        }
    }

    #[test]
    fn loaded_search_respects_visibility_and_returns_jump_targets() {
        use diddy_core::{SearchOrder, search::search_loaded};
        let mut hidden = text("hidden café", "a", 4000);
        let ItemKind::Event(event) = &mut hidden.kind else {
            unreachable!()
        };
        event.card_action = true;
        let items = [
            text("old café", "a", 1),
            text("CAFÉ", "b", 2000),
            text("new café", "a", 3000),
            hidden,
        ];
        let filter = TimelineFilter {
            expired_before_ms: Some(1000),
            ..TimelineFilter::SHOW_ALL
        };
        let find = |order| search_loaded("!room", &items, &filter, "café", order).hits;
        let recent = find(SearchOrder::Recent);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].event_id, "$new café");
        assert_eq!(recent[1].room_id, "!room");
        assert_eq!(find(SearchOrder::Relevance)[0].event_id, "$CAFÉ");
    }

    fn text(id: &str, sender: &str, ts: u64) -> TimelineItem {
        TimelineItem {
            id: id.into(),
            kind: ItemKind::Event(EventItem {
                event_id: Some(format!("${id}")),
                transaction_id: None,
                sender: user(sender),
                timestamp_ms: ts,
                is_own: false,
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
                relations: Default::default(),
            }),
        }
    }

    #[test]
    fn cards_and_bare_pictures_have_no_bubble_around_them() {
        let ItemKind::Event(mut event) = text("a", "al", 0).kind else {
            unreachable!()
        };
        assert!(in_bubble(&event));
        let mut picture = diddy_core::MediaContent {
            kind: diddy_core::MediaKind::Image,
            filename: "a.png".into(),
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
        };
        event.content = EventContent::Media(Box::new(picture.clone()));
        assert!(!in_bubble(&event));
        picture.caption = Some(diddy_core::Caption {
            body: "Look".into(),
            formatted_html: None,
        });
        event.content = EventContent::Media(Box::new(picture));
        assert!(in_bubble(&event));
    }

    fn reply_in(root: &str, id: &str, sender: &str, ts: u64) -> TimelineItem {
        let mut item = text(id, sender, ts);
        if let ItemKind::Event(event) = &mut item.kind {
            event.relations.thread_root = Some(root.into());
        }
        item
    }

    /// One batch as the timeline views apply it.
    fn apply_batch(
        items: &mut Vec<TimelineItem>,
        index: &mut TimelineIndex,
        diffs: Vec<TimelineDiff>,
    ) {
        let mut batch = IndexBatch::default();
        for group in diff_groups(&diffs) {
            batch.apply(items, group);
        }
        index.update(items, batch);
    }

    #[test]
    fn consecutive_messages_keep_the_latest_sender_name() {
        let mut items = vec![
            text("1", "alice", 1),
            text("2", "alice", 2),
            text("3", "alice", 3),
        ];
        for item in &mut items[1..] {
            let ItemKind::Event(event) = &mut item.kind else {
                unreachable!()
            };
            event.sender.name = "Alice Smith".into();
        }
        let index = from_scratch(&items);
        assert_eq!(index.sender_name("@alice:example.org"), Some("Alice Smith"));
        assert_eq!(index.event_at("$3"), Some(2));
    }

    #[test]
    #[ignore = "manual timeline index benchmark"]
    fn measure_sender_index_rebuilds() {
        for (senders, burst) in [(32, 3), (32, 1), (5000, 1)] {
            let items: Vec<_> = (0..5000)
                .map(|i| {
                    text(
                        &format!("{i:043}"),
                        &format!("user{:04}", i / burst % senders),
                        i,
                    )
                })
                .collect();
            let mut index = from_scratch(&items);
            let mut samples = [0; 21];
            for sample in &mut samples {
                let start = std::time::Instant::now();
                for _ in 0..20 {
                    index.rebuild(std::hint::black_box(&items));
                    std::hint::black_box(&index);
                }
                *sample = start.elapsed().as_nanos() / 20;
            }
            samples.sort_unstable();
            eprintln!(
                "{senders} senders, groups of {burst}, median {} ns per rebuild",
                samples[10]
            );
        }
    }

    const CLEAR: TrustWarning = TrustWarning {
        severity: TrustSeverity::Red,
        reason: TrustReason::SentInClear,
    };

    /// The warnings by the index are those a search through the items finds.
    fn assert_same_warnings(index: &TimelineIndex, items: &[TimelineItem]) {
        for ix in 0..=items.len() {
            let searched = diddy_core::warning_at(items, ix);
            assert_eq!(index.warning_at(items, ix), searched, "row {ix}");
        }
    }

    #[test]
    fn the_marks_of_the_index_follow_the_rows() {
        let row = |id: &str, turns_on: bool, encrypted: bool| {
            let mut item = text(id, "al", 0);
            if let ItemKind::Event(event) = &mut item.kind {
                event.turns_on_encryption = turns_on;
                event.encrypted = encrypted;
                event.trust = (!turns_on && !encrypted).then_some(TrustWarning {
                    severity: TrustSeverity::Grey,
                    reason: TrustReason::MaybeBeforeEncryption,
                });
            }
            item
        };
        const MAYBE: Option<TrustReason> = Some(TrustReason::MaybeBeforeEncryption);
        const SENT: Option<TrustReason> = Some(TrustReason::SentInClear);
        let mut items = Vec::new();
        let mut index = TimelineIndex::default();
        let mut step = |diff, expected: &[Option<TrustReason>]| {
            apply_batch(&mut items, &mut index, vec![diff]);
            assert_same_warnings(&index, &items);
            let reasons: Vec<_> = (0..items.len())
                .map(|ix| index.warning_at(&items, ix).map(|warning| warning.reason))
                .collect();
            assert_eq!(reasons, expected);
        };
        step(
            TimelineDiff::Append(vec![row("a", false, false), row("b", false, false)]),
            &[MAYBE, MAYBE],
        );
        step(
            TimelineDiff::Insert {
                index: 1,
                item: row("secret", false, true),
            },
            &[MAYBE, None, SENT],
        );
        // An edit: the message no longer tells how it was sent.
        step(
            TimelineDiff::Set {
                index: 1,
                item: row("secret", false, false),
            },
            &[MAYBE, MAYBE, MAYBE],
        );
        step(
            TimelineDiff::PushBack(row("on", true, false)),
            &[None, None, None, None],
        );
        step(
            TimelineDiff::PushBack(row("c", false, false)),
            &[None, None, None, None, SENT],
        );
        step(
            TimelineDiff::PushFront(row("d", false, false)),
            &[None, None, None, None, None, SENT],
        );
        step(
            TimelineDiff::Remove { index: 4 },
            &[MAYBE, MAYBE, MAYBE, MAYBE, MAYBE],
        );
    }

    fn from_scratch(items: &[TimelineItem]) -> TimelineIndex {
        let mut index = TimelineIndex::default();
        index.rebuild(items);
        index
    }

    /// Applies `diffs` in groups and one by one, compares the two after each
    /// group and returns the sizes of the groups.
    fn compare_with_sequential(mut items: Vec<TimelineItem>, diffs: &[TimelineDiff]) -> Vec<usize> {
        let mut expected = items.clone();
        let mut index = from_scratch(&items);
        let mut batch = IndexBatch::default();
        let mut sizes = Vec::new();
        for group in diff_groups(diffs) {
            sizes.push(group.len());
            let mut appended = false;
            let mut changes = Vec::new();
            for diff in group {
                let change = apply_diff(&mut expected, diff.clone()).unwrap();
                appended |= adds_at_end(&change, expected.len());
                changes.push(change);
            }
            let change = batch.apply(&mut items, group).unwrap();
            assert_eq!(items, expected);
            assert_eq!(adds_at_end(&change, items.len()), appended);
            if let [single] = changes.as_slice() {
                assert_eq!(&change, single);
            } else {
                // The rows put in one by one, as one block from the topmost.
                let top = changes.iter().map(|change| match change {
                    RowChange::Splice { range, count: 1 } if range.is_empty() => range.start,
                    other => panic!("grouped {other:?}"),
                });
                let top = top.min().unwrap();
                assert_eq!(
                    change,
                    RowChange::Splice {
                        range: top..top,
                        count: group.len()
                    }
                );
            }
        }
        index.update(&items, batch);
        assert_eq!(index, from_scratch(&expected));
        sizes
    }

    #[test]
    fn grouped_prepends_match_sequential_edits_at_each_boundary() {
        let front = |id| TimelineDiff::PushFront(text(id, "al", 0));
        let diffs = [
            front("b"),
            TimelineDiff::PushFront(state("a", "al", 0)),
            TimelineDiff::Set {
                index: 1,
                item: text("c", "bo", 1),
            },
            front("e"),
            front("d"),
            TimelineDiff::Remove { index: 2 },
            front("f"),
            TimelineDiff::Clear,
            front("h"),
            front("g"),
        ];
        for items in [vec![], vec![text("old", "al", 2)]] {
            assert_eq!(
                compare_with_sequential(items, &diffs),
                [2, 1, 2, 1, 1, 1, 2]
            );
        }
    }

    #[test]
    fn grouped_inserts_match_sequential_edits_at_each_boundary() {
        let insert = |index, id| TimelineDiff::Insert {
            index,
            item: text(id, "al", 0),
        };
        let diffs = [
            insert(1, "a"),
            insert(2, "b"),
            insert(3, "c"),
            // The same place again: above the one before, not below it.
            insert(3, "d"),
            // Further up, and a run of its own.
            insert(0, "e"),
            insert(1, "f"),
            // A gap.
            insert(3, "g"),
            TimelineDiff::Set {
                index: 4,
                item: text("set", "bo", 1),
            },
            insert(4, "h"),
            insert(5, "i"),
            // The next index, but the rows moved in between.
            TimelineDiff::Remove { index: 2 },
            insert(6, "j"),
            // Prepends and inserts do not mix.
            TimelineDiff::PushFront(text("k", "al", 0)),
            TimelineDiff::PushFront(text("l", "al", 0)),
            insert(1, "m"),
            insert(2, "n"),
            TimelineDiff::Clear,
            // Past the end.
            insert(5, "o"),
            insert(6, "p"),
            TimelineDiff::PushBack(text("q", "al", 0)),
            insert(3, "r"),
            insert(usize::MAX, "s"),
            insert(0, "t"),
        ];
        let old = ["x", "y", "z"].map(|id| text(id, "al", 2));
        for loaded in 0..=old.len() {
            assert_eq!(
                compare_with_sequential(old[..loaded].to_vec(), &diffs),
                [3, 1, 2, 1, 1, 2, 1, 1, 2, 2, 1, 2, 1, 1, 1, 1],
                "{loaded} loaded"
            );
        }
    }

    #[test]
    fn the_index_after_a_batch_is_the_one_read_from_scratch() {
        // Xorshift with a fixed seed: the same sequences on every run.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut random = move |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let quote = |random: &mut dyn FnMut(usize) -> usize| diddy_core::ReplyPreview {
            event_id: "$quoted".into(),
            state: match random(4) {
                0 => ReplyState::Loading,
                n => ReplyState::Ready {
                    sender: "quoted".into(),
                    sender_id: format!("@quoted{n}:example.org"),
                    sender_avatar: None,
                    snippet: String::new(),
                    sent_ms: 0,
                    trust: None,
                },
            },
            elsewhere: None,
        };
        // The same row with one thing about it changed.
        let change = |random: &mut dyn FnMut(usize) -> usize, item: &TimelineItem| {
            let mut item = item.clone();
            if let ItemKind::Event(event) = &mut item.kind {
                match random(12) {
                    8 => event.encrypted = !event.encrypted,
                    9 => event.turns_on_encryption = !event.turns_on_encryption,
                    0 => event.sender.name = format!("new {}", random(3)),
                    1 => event.sender.avatar_url = Some(format!("mxc://x/{}", random(3))),
                    2 => event.timestamp_ms = random(1000) as u64,
                    3 => event.event_id = Some(format!("$sent{}", random(50))),
                    4 => event.content = EventContent::Redacted { reason: None },
                    5 => event.relations.in_reply_to = Some(quote(random)),
                    6 => event.relations.thread_root = Some(format!("$root{}", random(3))),
                    7 => event.sender = user("fay"),
                    _ => event.read_receipts.push(user("gus")),
                }
            }
            item
        };
        let mut next = 0_usize;
        let mut make = |random: &mut dyn FnMut(usize) -> usize| {
            next += 1;
            let id = format!("{next}");
            match random(10) {
                0 => TimelineItem {
                    id,
                    kind: ItemKind::ReadMarker,
                },
                1 => TimelineItem {
                    id,
                    kind: ItemKind::DateDivider { timestamp_ms: 0 },
                },
                kind => {
                    let sender = ["al", "bea", "cy", "dee", "eve"][random(5)];
                    let mut item = text(&id, sender, random(1000) as u64);
                    if let ItemKind::Event(event) = &mut item.kind {
                        event.encrypted = next.is_multiple_of(7);
                        event.turns_on_encryption = next.is_multiple_of(23);
                        event.trust = next.is_multiple_of(3).then_some(CLEAR);
                        event.sender.name = format!("{sender} {}", random(3));
                        if kind < 4 {
                            event.relations.thread_root = Some(format!("$root{}", random(3)));
                        }
                        match random(12) {
                            // Still being sent.
                            0 => event.event_id = None,
                            // Twice in the timeline: the lower one counts.
                            1 => event.event_id = Some(format!("${}", random(next) + 1)),
                            2 => event.relations.in_reply_to = Some(quote(random)),
                            _ => {}
                        }
                    }
                    item
                }
            }
        };
        let mut items = Vec::new();
        let mut index = TimelineIndex::default();
        // Batches that changed rows in place or moved them, without a rebuild.
        let mut read_in_part = 0;
        for round in 0..3000 {
            // A third of the batches only adds at the end, and a third is what a
            // sync brings: few of those need the whole timeline read.
            let style = round % 3;
            // Right below the last insert, as in a page of history.
            let mut below = 0;
            let mut expected = items.clone();
            let mut diffs = Vec::new();
            for _ in 0..random(8) {
                // Sometimes past the end, which `apply_diff` must stand.
                let at = random(expected.len() + 2);
                let kind = match style {
                    0 => random(2),
                    1 => 12 + random(5),
                    _ => random(17),
                };
                let diff = match kind {
                    0 => TimelineDiff::PushBack(make(&mut random)),
                    1 => TimelineDiff::Append(vec![make(&mut random), make(&mut random)]),
                    2 => TimelineDiff::PushFront(make(&mut random)),
                    kind @ (3 | 4) => {
                        let index = if kind == 3 { at } else { below };
                        below = index + 1;
                        TimelineDiff::Insert {
                            index,
                            item: make(&mut random),
                        }
                    }
                    5 | 6 => TimelineDiff::Set {
                        index: at,
                        item: make(&mut random),
                    },
                    7 => TimelineDiff::Remove { index: at },
                    8 => TimelineDiff::PopFront,
                    9 => TimelineDiff::PopBack,
                    10 if random(4) == 0 => TimelineDiff::Truncate { length: at },
                    11 if random(8) == 0 => TimelineDiff::Clear,
                    11 if random(8) == 0 => TimelineDiff::Reset(vec![make(&mut random)]),
                    12 | 13 if at < expected.len() => TimelineDiff::Set {
                        index: at,
                        item: change(&mut random, &expected[at]),
                    },
                    // The read marker moves.
                    14 => {
                        let marker = (expected.iter())
                            .position(|item| matches!(item.kind, ItemKind::ReadMarker));
                        match marker {
                            Some(index) => TimelineDiff::Remove { index },
                            None => TimelineDiff::Insert {
                                index: at,
                                item: TimelineItem {
                                    id: "marker".into(),
                                    kind: ItemKind::ReadMarker,
                                },
                            },
                        }
                    }
                    15 => TimelineDiff::Insert {
                        index: at,
                        item: make(&mut random),
                    },
                    _ => TimelineDiff::PushBack(make(&mut random)),
                };
                apply_diff(&mut expected, diff.clone());
                diffs.push(diff);
            }
            let before = REBUILDS.get();
            let in_place = diffs.iter().any(|diff| {
                matches!(
                    diff,
                    TimelineDiff::Set { .. }
                        | TimelineDiff::Insert { .. }
                        | TimelineDiff::Remove { .. }
                )
            });
            apply_batch(&mut items, &mut index, diffs);
            if in_place && REBUILDS.get() == before {
                read_in_part += 1;
            }
            assert_eq!(items, expected, "round {round}");
            assert_eq!(index, from_scratch(&items), "round {round}");
            assert_same_warnings(&index, &items);
        }
        assert!(read_in_part > 200, "only {read_in_part} read in part");
    }

    #[test]
    fn what_a_sync_brings_does_not_read_the_whole_timeline() {
        let event = |item: &TimelineItem, change: &dyn Fn(&mut EventItem)| {
            let mut item = item.clone();
            if let ItemKind::Event(event) = &mut item.kind {
                change(event);
            }
            item
        };
        let marker = TimelineItem {
            id: "marker".into(),
            kind: ItemKind::ReadMarker,
        };
        let mut echo = text("echo", "al", 4);
        if let ItemKind::Event(event) = &mut echo.kind {
            event.event_id = None;
        }
        let mut items = vec![
            text("a", "al", 0),
            marker.clone(),
            reply_in("$a", "b", "bea", 1),
            text("c", "al", 2),
        ];
        let mut index = from_scratch(&items);
        let mut rebuilds = |diffs: &dyn Fn(&[TimelineItem]) -> Vec<TimelineDiff>| {
            let before = REBUILDS.get();
            let diffs = diffs(&items);
            apply_batch(&mut items, &mut index, diffs);
            let rebuilds = REBUILDS.get() - before;
            assert_eq!(index, from_scratch(&items));
            rebuilds
        };
        let set = |index, item| TimelineDiff::Set { index, item };
        // A receipt on a thread reply goes, a new message has it, and the read
        // marker moves down.
        let message = rebuilds(&|items| {
            vec![
                set(
                    2,
                    event(&items[2], &|event| event.read_receipts.push(user("cy"))),
                ),
                TimelineDiff::PushBack(reply_in("$a", "d", "cy", 3)),
                TimelineDiff::Remove { index: 1 },
                TimelineDiff::Insert {
                    index: 3,
                    item: marker.clone(),
                },
            ]
        });
        assert_eq!(message, 0);
        // One's own message is sent: its row gets an event id.
        assert_eq!(rebuilds(&|_| vec![TimelineDiff::PushBack(echo.clone())]), 0);
        let sent = rebuilds(&|items| {
            let last = items.len() - 1;
            let sent = event(&items[last], &|event| event.event_id = Some("$echo".into()));
            vec![set(last, sent)]
        });
        assert_eq!(sent, 0);
        // A deleted reply no longer counts for its thread.
        let deleted = rebuilds(&|items| {
            let deleted = event(&items[1], &|event| {
                event.content = EventContent::Redacted { reason: None };
            });
            vec![set(1, deleted)]
        });
        assert_eq!(deleted, 1);
    }

    #[test]
    fn a_batch_reads_the_whole_timeline_once_at_most() {
        let mut items = vec![text("a", "al", 0), text("b", "al", 1)];
        let mut index = from_scratch(&items);
        let mut rebuilds = |diffs| {
            let before = REBUILDS.get();
            apply_batch(&mut items, &mut index, diffs);
            REBUILDS.get() - before
        };
        // A page of history: rows put in above, and receipts that move.
        let mut page: Vec<_> = (0..128)
            .map(|i| TimelineDiff::Insert {
                index: 1 + i,
                item: text(&format!("old{i}"), "bea", 0),
            })
            .collect();
        page.extend((0..68).map(|i| TimelineDiff::Set {
            index: i,
            item: text(&format!("set{i}"), "bea", 0),
        }));
        // The rows go in together.
        assert_eq!(diff_groups(&page).count(), 1 + 68);
        assert_eq!(rebuilds(page), 1);
        // New messages are only added.
        let new = vec![
            TimelineDiff::PushBack(text("c", "al", 2)),
            TimelineDiff::PushBack(text("d", "al", 3)),
        ];
        assert_eq!(rebuilds(new), 0);
        assert_eq!(rebuilds(Vec::new()), 0);
    }

    #[test]
    fn a_thread_line_joins_the_summary_with_the_loaded_replies() {
        let root = text("root", "mia", 1);
        let ItemKind::Event(mut event) = root.kind.clone() else {
            unreachable!()
        };
        let mut index = TimelineIndex::default();
        index.rebuild(std::slice::from_ref(&root));
        assert_eq!(index.thread_line(&event), None);

        // Only the server's word: the last reply.
        event.relations.thread_summary = Some(diddy_core::ThreadSummary {
            reply_count: 7,
            latest: Some(diddy_core::ThreadReply {
                sender: "zoe".into(),
                sender_id: user("zoe").id,
                sender_avatar: None,
                sent_ms: 50,
                snippet: "hi".into(),
            }),
        });
        let line = index.thread_line(&event).unwrap();
        assert_eq!((line.replies, line.last_ms), (7, Some(50)));
        assert_eq!(line.people, [user("zoe")]);

        // Loaded replies: each person once, the latest at the end.
        let names = |line: &ThreadLine| {
            line.people
                .iter()
                .map(|user| user.name.clone())
                .collect::<Vec<_>>()
        };
        index.rebuild(&[
            root,
            reply_in("$root", "1", "leo", 10),
            reply_in("$root", "2", "noah", 20),
            reply_in("$root", "3", "kai", 30),
            reply_in("$root", "4", "leo", 40),
            reply_in("$other", "5", "ida", 45),
        ]);
        let line = index.thread_line(&event).unwrap();
        assert_eq!(names(&line), ["kai", "leo", "zoe"]);
        assert_eq!((line.replies, line.last_ms), (7, Some(50)));

        // A reply newer than the summary.
        event.relations.thread_summary = None;
        let line = index.thread_line(&event).unwrap();
        assert_eq!(names(&line), ["noah", "kai", "leo"]);
        assert_eq!((line.replies, line.last_ms), (4, Some(40)));
    }

    fn state(id: &str, sender: &str, ts: u64) -> TimelineItem {
        let mut item = text(id, sender, ts);
        if let ItemKind::Event(event) = &mut item.kind {
            event.content = EventContent::State(diddy_core::state_text::StateContent {
                kind: diddy_core::state_text::StateKind::Join,
                sentence: diddy_core::state_text::StateSentence::NoChange,
            });
        }
        item
    }

    const ALL: &TimelineFilter = &TimelineFilter {
        hide_membership: false,
        hide_profile: false,
        show_hidden: true,
        expired_before_ms: None,
    };

    fn ids(items: &[TimelineItem]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn initial_history_counts_events_but_skips_virtual_rows() {
        let mut items = vec![text("a", "al", 0); 24];
        items.push(TimelineItem {
            id: "marker".into(),
            kind: ItemKind::ReadMarker,
        });
        assert!(needs_more_history(&items));
        items.push(state("s", "al", 1));
        assert!(!needs_more_history(&items));
    }

    #[test]
    fn diffs_update_items_and_report_row_changes() {
        let mut items = vec![text("a", "al", 0)];

        let change = apply_diff(
            &mut items,
            TimelineDiff::Append(vec![text("b", "al", 1), text("c", "al", 2)]),
        );
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 1..1,
                count: 2
            })
        );
        assert_eq!(ids(&items), ["a", "b", "c"]);

        let change = apply_diff(&mut items, TimelineDiff::PushFront(text("z", "al", 0)));
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 0..0,
                count: 1
            })
        );

        let change = apply_diff(
            &mut items,
            TimelineDiff::Insert {
                index: 2,
                item: text("m", "al", 1),
            },
        );
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 2..2,
                count: 1
            })
        );
        assert_eq!(ids(&items), ["z", "a", "m", "b", "c"]);

        let change = apply_diff(
            &mut items,
            TimelineDiff::Set {
                index: 1,
                item: text("a2", "al", 0),
            },
        );
        assert_eq!(change, Some(RowChange::Update(1)));

        let change = apply_diff(&mut items, TimelineDiff::Remove { index: 0 });
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 0..1,
                count: 0
            })
        );

        apply_diff(&mut items, TimelineDiff::PopBack);
        apply_diff(&mut items, TimelineDiff::PopFront);
        assert_eq!(ids(&items), ["m", "b"]);

        let change = apply_diff(&mut items, TimelineDiff::Truncate { length: 1 });
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 1..2,
                count: 0
            })
        );
        assert_eq!(ids(&items), ["m"]);

        let change = apply_diff(&mut items, TimelineDiff::Reset(vec![text("r", "al", 0)]));
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 0..1,
                count: 1
            })
        );
        let change = apply_diff(&mut items, TimelineDiff::Clear);
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 0..1,
                count: 0
            })
        );
        assert!(items.is_empty());
    }

    #[test]
    fn out_of_range_diffs_are_ignored() {
        let mut items = vec![text("a", "al", 0)];
        assert_eq!(
            apply_diff(&mut items, TimelineDiff::Remove { index: 5 }),
            None
        );
        assert_eq!(
            apply_diff(
                &mut items,
                TimelineDiff::Set {
                    index: 5,
                    item: text("x", "al", 0)
                }
            ),
            None
        );
        assert_eq!(
            apply_diff(&mut items, TimelineDiff::Truncate { length: 9 }),
            None
        );
        let mut empty = Vec::new();
        assert_eq!(apply_diff(&mut empty, TimelineDiff::PopBack), None);
        assert_eq!(apply_diff(&mut empty, TimelineDiff::PopFront), None);
        // Insert past the end is clamped to an append.
        let change = apply_diff(
            &mut items,
            TimelineDiff::Insert {
                index: 9,
                item: text("b", "al", 0),
            },
        );
        assert_eq!(
            change,
            Some(RowChange::Splice {
                range: 1..1,
                count: 1
            })
        );
    }

    #[test]
    fn neighbours_cover_adjacent_rows() {
        let splice = RowChange::Splice {
            range: 3..3,
            count: 1,
        };
        assert_eq!(neighbours(&splice, 10), 2..5);
        assert_eq!(neighbours(&RowChange::Update(0), 3), 0..2);
        assert_eq!(neighbours(&RowChange::Update(2), 3), 1..3);
    }

    #[test]
    fn consecutive_messages_of_one_sender_group() {
        let items = vec![
            text("a", "al", 0),
            text("b", "al", 60_000),
            text("c", "bo", 61_000),
            text("d", "bo", 61_000 + GROUP_WINDOW_MS + 1),
        ];
        assert!(is_group_start(&items, 0, ALL));
        assert!(!is_group_start(&items, 1, ALL));
        assert!(is_group_start(&items, 2, ALL));
        assert!(is_group_start(&items, 3, ALL));
    }

    #[test]
    fn hidden_card_commands_do_not_split_groups() {
        let mut command = text("c", "bob", 1_500);
        if let ItemKind::Event(event) = &mut command.kind {
            event.card_action = true;
        }
        let items = vec![
            text("a", "alice", 1_000),
            command,
            text("b", "alice", 2_000),
        ];
        assert!(!is_shown(&items, 1, ALL));
        assert!(!is_group_start(&items, 2, ALL));
    }

    #[test]
    fn only_a_visible_live_tail_with_focus_or_direct_interaction_is_read() {
        assert!(!is_watching(true, false, false));
        assert!(!is_watching(false, false, true));
        assert!(!is_watching(true, true, true));
        assert!(is_watching(true, false, true));
        let items = [text("a", "al", 0), text("b", "al", 1)];
        assert_eq!(read_target(&items, None), Some("$b"));
        assert_eq!(read_target(&items, Some("$b")), None);
        assert_eq!(read_target(&items, Some("$a")), Some("$b"));
    }

    #[test]
    fn pending_local_echoes_are_never_receipt_targets() {
        let mut local = text("pending", "me", 1);
        if let ItemKind::Event(event) = &mut local.kind {
            event.event_id = None;
        }
        assert_eq!(latest_event_id(std::slice::from_ref(&local)), None);
        assert_eq!(
            latest_event_id(&[text("seen", "al", 0), local]),
            Some("$seen")
        );
    }

    #[test]
    fn the_read_marker_takes_no_space_and_does_not_break_a_group() {
        let marker = TimelineItem {
            id: "m".into(),
            kind: ItemKind::ReadMarker,
        };
        let items = vec![text("a", "al", 0), marker, text("b", "al", 1)];
        assert!(!is_shown(&items, 1, ALL));
        assert!(!is_group_start(&items, 2, ALL));
    }

    #[test]
    fn dividers_and_state_events_break_groups() {
        let divider = TimelineItem {
            id: "d".into(),
            kind: ItemKind::DateDivider { timestamp_ms: 0 },
        };
        let items = vec![
            text("a", "al", 0),
            divider,
            text("b", "al", 1),
            state("s", "al", 2),
            text("c", "al", 3),
        ];
        assert!(is_group_start(&items, 2, ALL));
        assert!(is_group_start(&items, 3, ALL));
        assert!(is_group_start(&items, 4, ALL));
        assert!(is_group_start(&items, 99, ALL));
    }

    #[test]
    fn hidden_events_neither_show_nor_break_groups() {
        let divider = |id: &str| TimelineItem {
            id: id.into(),
            kind: ItemKind::DateDivider { timestamp_ms: 0 },
        };
        let mut items = vec![
            divider("d1"),
            state("join", "al", 0),
            divider("d2"),
            text("a", "al", 1),
            state("topic", "al", 2),
            text("b", "al", 3),
        ];
        if let ItemKind::Event(event) = &mut items[1].kind {
            event.category = EventCategory::Membership;
        }
        if let ItemKind::Event(event) = &mut items[4].kind {
            event.category = EventCategory::Hidden;
        }
        let filter = TimelineFilter {
            hide_membership: true,
            ..TimelineFilter::default()
        };
        // A day of hidden joins keeps no divider.
        assert!(!is_shown(&items, 0, &filter));
        assert!(!is_shown(&items, 1, &filter));
        assert!(is_shown(&items, 2, &filter));
        assert!(!is_shown(&items, 4, &filter));
        // The hidden state line no longer splits Al's messages.
        assert!(!is_group_start(&items, 5, &filter));
        assert!(is_group_start(&items, 5, ALL));
        assert!(is_shown(&items, 0, ALL));
    }

    #[test]
    fn receipts_collapse_after_three() {
        let users: Vec<_> = ["a", "b", "c", "d", "e"].into_iter().map(user).collect();
        let (shown, more) = summarise_receipts(&users, MAX_RECEIPT_AVATARS);
        assert_eq!(shown.len(), 3);
        assert_eq!(more, 2);
        let (shown, more) = summarise_receipts(&users[..2], MAX_RECEIPT_AVATARS);
        assert_eq!((shown.len(), more), (2, 0));
        let (shown, more) = summarise_receipts(&[], MAX_RECEIPT_AVATARS);
        assert_eq!((shown.len(), more), (0, 0));
    }

    #[test]
    fn typing_sentences() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(typing_text(&[]), None);
        assert_eq!(
            typing_text(&names(&["Ava"])).as_deref(),
            Some("Ava is typing...")
        );
        assert_eq!(
            typing_text(&names(&["Ava", "Leo"])).as_deref(),
            Some("Ava and Leo are typing...")
        );
        assert_eq!(
            typing_text(&names(&["Ava", "Leo", "Mia"])).as_deref(),
            Some("Ava, Leo and Mia are typing...")
        );
        assert_eq!(
            typing_text(&names(&["Ava", "Leo", "Mia", "Zoe"])).as_deref(),
            Some("Ava, Leo, Mia and 1 others are typing...")
        );
        assert_eq!(
            typing_text(&names(&["A", "B", "C", "D", "E", "F"])).as_deref(),
            Some("A, B, C and 3 others are typing...")
        );
    }

    #[test]
    fn typing_names_are_marked_for_bold() {
        let parts = typing_parts(&["Ava".to_owned(), "Leo".to_owned()]).unwrap();
        assert_eq!(
            parts,
            [
                TypingPart::Name("Ava".into()),
                TypingPart::Glue(" and ".into()),
                TypingPart::Name("Leo".into()),
                TypingPart::Glue(" are typing...".into()),
            ]
        );
    }

    #[test]
    fn dismissing_the_typing_pill_lasts_until_the_set_changes() {
        let ava = vec!["Ava".to_owned()];
        let both = vec!["Ava".to_owned(), "Leo".to_owned()];
        assert!(!typing_visible(&[], None));
        assert!(typing_visible(&ava, None));
        assert!(!typing_visible(&ava, Some(&ava)));
        assert!(typing_visible(&both, Some(&ava)));
        // Nobody typing any more: the next time someone does, it shows again
        // only if the caller forgot the dismissal, which it does on change.
        assert!(!typing_visible(&[], Some(&ava)));
    }

    #[test]
    fn css_ease_matches_the_browser_curve() {
        assert!(css_ease(0.).abs() < 1e-4);
        assert!((css_ease(1.) - 1.).abs() < 1e-4);
        // Reference values of cubic-bezier(0.25, 0.1, 0.25, 1).
        assert!((css_ease(0.25) - 0.4085).abs() < 2e-3);
        assert!((css_ease(0.5) - 0.8024).abs() < 2e-3);
        assert!((css_ease(0.75) - 0.9605).abs() < 2e-3);
        // Out of range is clamped, and the curve never goes back.
        assert!(css_ease(-1.).abs() < 1e-4);
        assert!((css_ease(2.) - 1.).abs() < 1e-4);
        let mut last = 0.;
        for step in 0..=100 {
            let value = css_ease(step as f32 / 100.);
            assert!(value >= last - 1e-5);
            last = value;
        }
    }

    #[test]
    fn the_typing_pill_slides_up_from_half_its_height() {
        assert_eq!(typing_pill_rise(0.), (0., 12.));
        assert_eq!(typing_pill_rise(0.5), (0.5, 6.));
        assert_eq!(typing_pill_rise(1.), (1., 0.));
        assert_eq!(typing_pill_rise(3.), (1., 0.));
    }

    #[test]
    fn typing_dots_pulse_one_after_another() {
        assert_eq!(typing_dot_opacity(0., 0), 1.);
        assert!((typing_dot_opacity(0.5, 0) - 0.4).abs() < 1e-6);
        // The second dot lags a sixth of a cycle behind the first.
        assert!(typing_dot_opacity(1. / 6., 1) > 0.99);
        assert!(typing_dot_opacity(0.25, 0) < typing_dot_opacity(0.25, 1));
        for phase in [0., 0.1, 0.33, 0.7, 0.99] {
            for dot in 0..3 {
                assert!((0.4..=1.).contains(&typing_dot_opacity(phase, dot)));
            }
        }
    }

    #[test]
    fn typing_dots_change_little_between_their_frames() {
        let frame = 1. / (TYPING_DOTS_FPS * TYPING_DOTS_CYCLE.as_secs_f32());
        // Well below every display rate, so they don't draw every frame.
        const { assert!(TYPING_DOTS_FPS <= 30.) };
        for step in 0..1000 {
            let phase = step as f32 / 1000.;
            for dot in 0..3 {
                let change =
                    (typing_dot_opacity(phase + frame, dot) - typing_dot_opacity(phase, dot)).abs();
                assert!(change <= 0.125 + 1e-4, "{change} at {phase} for dot {dot}");
            }
        }
    }

    #[test]
    fn time_and_day_labels() {
        let time = date(2026, 12, 3)
            .at(14, 5, 9, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap();
        assert_eq!(clock_label_with(&time, true), "14:05");
        assert_eq!(clock_label_with(&time, false), "2:05 PM");

        let day = date(2026, 12, 3);
        assert_eq!(day_label(day, day), "Today");
        assert_eq!(day_label(day, day.tomorrow().unwrap()), "Yesterday");
        assert_eq!(day_label(day, date(2026, 12, 20)), "3 December 2026");
    }

    #[test]
    fn header_time_names_yesterday_and_older_dates() {
        let time = date(2026, 12, 5)
            .at(9, 43, 7, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap();
        let on = |day| date(2026, 12, day);
        assert_eq!(
            header_time_label(&time, on(5), false, "D MMM YYYY"),
            "9:43 AM"
        );
        assert_eq!(
            header_time_label(&time, on(6), false, "D MMM YYYY"),
            "Yesterday 9:43 AM"
        );
        assert_eq!(
            header_time_label(&time, on(9), false, "D MMM YYYY"),
            "5 Dec 2026 9:43 AM"
        );
        assert_eq!(
            header_time_label(&time, on(9), true, "D MMM YYYY"),
            "5 Dec 2026 09:43"
        );
        assert_eq!(
            full_time_label(&time, false, "D MMM YYYY"),
            "5 Dec 2026\n9:43:07 AM"
        );
        assert_eq!(
            full_time_label(&time, true, "D MMM YYYY"),
            "5 Dec 2026\n09:43:07"
        );
        // The user's own date format applies.
        assert_eq!(
            header_time_label(&time, on(9), false, "YYYY-MM-DD"),
            "2026-12-05 9:43 AM"
        );
    }

    #[test]
    fn the_quote_bend_ends_before_the_quote() {
        // The timeline's 42 px avatar + 12 px gap.
        let wide = quote_geometry(54., 36., 20.);
        assert_eq!((wide.bend_left, wide.bend_width), (20., 30.));
        // A narrower avatar column shortens it but never to nothing.
        assert_eq!(quote_geometry(36., 28., 20.).bend_width, 16.);
        assert_eq!(quote_geometry(10., 36., 20.).bend_width, 4.);
    }

    #[test]
    fn new_state_is_found() {
        let shown = vec![text("a", "al", 10), state("s", "al", 20)];
        assert!(diffs_bring_new_state(
            &shown,
            &[TimelineDiff::PushBack(state("t", "al", 30))]
        ));
        assert!(diffs_bring_new_state(
            &shown,
            &[TimelineDiff::Append(vec![
                text("b", "al", 30),
                state("t", "al", 31)
            ])]
        ));
        // Nothing shown yet: whatever comes is new.
        assert!(diffs_bring_new_state(
            &[],
            &[TimelineDiff::PushBack(state("t", "al", 1))]
        ));
        assert!(!diffs_bring_new_state(
            &shown,
            &[TimelineDiff::PushBack(text("b", "al", 30))]
        ));
        assert!(!diffs_bring_new_state(&shown, &[TimelineDiff::Clear]));
    }

    #[test]
    fn history_and_changed_rows_are_not_new_state() {
        let shown = vec![text("a", "al", 10), state("s", "al", 20)];
        // A page of older messages.
        assert!(!diffs_bring_new_state(
            &shown,
            &[
                TimelineDiff::PushFront(state("old", "al", 5)),
                TimelineDiff::Insert {
                    index: 1,
                    item: state("older", "al", 4)
                },
            ]
        ));
        // The newest row again, with a read receipt on it.
        assert!(!diffs_bring_new_state(
            &shown,
            &[TimelineDiff::Set {
                index: 1,
                item: state("s", "al", 20)
            }]
        ));
    }

    #[test]
    fn replies_start_their_own_group() {
        let mut items = vec![text("a", "al", 0), text("b", "al", 1_000)];
        assert!(!is_group_start(&items, 1, ALL));
        if let ItemKind::Event(event) = &mut items[1].kind {
            event.relations.in_reply_to = Some(diddy_core::ReplyPreview {
                elsewhere: None,
                event_id: "$a".into(),
                state: diddy_core::ReplyState::Loading,
            });
        }
        assert!(is_group_start(&items, 1, ALL));
    }

    #[test]
    fn thread_replies_start_their_own_group() {
        let mut items = vec![text("a", "al", 0), text("b", "al", 1_000)];
        if let ItemKind::Event(event) = &mut items[1].kind {
            event.relations.thread_root = Some("$a".into());
        }
        assert!(is_group_start(&items, 1, ALL));
        // What the same person writes in the room after it is not in the thread.
        items.extend([text("c", "al", 2_000), text("d", "al", 3_000)]);
        assert!(is_group_start(&items, 2, ALL));
        assert!(!is_group_start(&items, 3, ALL));
    }

    #[test]
    fn typing_starts_once_and_renews() {
        let mut notifier = TypingNotifier::default();
        let t0 = Instant::now();
        assert_eq!(notifier.input("!r", true, t0), [("!r".to_string(), true)]);
        // Further keystrokes within the renew window send nothing.
        assert!(
            notifier
                .input("!r", true, t0 + Duration::from_secs(1))
                .is_empty()
        );
        // After the renew window the notice is refreshed.
        assert_eq!(
            notifier.input("!r", true, t0 + TYPING_RENEW),
            [("!r".to_string(), true)]
        );
    }

    #[test]
    fn typing_stops_on_empty_input_and_stop() {
        let mut notifier = TypingNotifier::default();
        let t0 = Instant::now();
        notifier.input("!r", true, t0);
        assert_eq!(notifier.input("!r", false, t0), [("!r".to_string(), false)]);
        assert_eq!(notifier.stop(), None);

        notifier.input("!r", true, t0);
        assert_eq!(notifier.stop(), Some(("!r".to_string(), false)));
        assert_eq!(notifier.room(), None);
    }

    #[test]
    fn typing_in_another_room_ends_the_old_notice() {
        let mut notifier = TypingNotifier::default();
        let t0 = Instant::now();
        notifier.input("!a", true, t0);
        assert_eq!(
            notifier.input("!b", true, t0),
            [("!a".to_string(), false), ("!b".to_string(), true)]
        );
        assert_eq!(notifier.room(), Some("!b"));
    }

    #[test]
    fn load_failures_say_what_did_not_load() {
        assert_eq!(
            load_failure_text(LoadFailure::Open, false),
            "Could not load this room."
        );
        assert_eq!(
            load_failure_text(LoadFailure::History, true),
            "Could not load older replies."
        );
        assert_eq!(
            load_failure_text(LoadFailure::Message, false),
            "Could not load the message."
        );
        assert_ne!(
            load_failure_text(LoadFailure::Open, true),
            load_failure_text(LoadFailure::History, true)
        );
    }

    /// A sender picks the timestamp of their event: no value may panic a
    /// label, in any time zone.
    #[test]
    fn no_timestamp_panics_a_label() {
        use crate::jump_to_time_model::{date_label, time_label};
        use crate::link_card_model::post_date_label;
        use crate::send_later_model::{PickerRange, format_send_at};
        use jiff::tz::Offset;

        let zones = [14, -12, 0].map(|hours| TimeZone::fixed(Offset::constant(hours)));
        let now = 1_800_000_000_000;
        let today = date(2027, 1, 15);
        let last = u64::try_from(jiff::Timestamp::MAX.as_millisecond()).unwrap();
        let values = [
            (0, true),
            (1, true),
            (last, true),
            (last + 1, false),
            // The last millisecond of the year 9999, and the last `chrono` counted.
            (253_402_300_799_999, false),
            (8_210_266_876_740_000, false),
            (8_210_266_876_799_999, false),
            (8_210_266_876_800_000, false),
            (i64::MAX as u64, false),
            (u64::MAX, false),
        ];
        for tz in zones {
            for (ms, known) in values {
                let time = time_in(ms, &tz);
                assert_eq!(time.is_some(), known, "{ms} {tz:?}");
                if let Some(time) = time {
                    header_time_label(&time, today, true, "D MMM YYYY");
                    full_time_label(&time, false, "D MMM YYYY");
                    day_label(time.date(), today);
                    crate::state_rows_model::created_by_line("ava", &time);
                }
                assert_eq!(date_label(ms, &tz).is_empty(), !known);
                assert_eq!(time_label(ms, true, &tz).is_empty(), !known);
                assert_eq!(format_send_at(ms, now, true, &tz) == ", ", !known);
                assert_eq!(format_send_at(now, ms, true, &tz) == ", ", !known);
                assert_eq!(PickerRange::new(ms, ms, ms, &tz).is_some(), known);
                let seconds = i64::try_from(ms / 1000).unwrap_or(i64::MAX);
                // Whole seconds: the first value past the end rounds back into it.
                post_date_label(&tz, seconds, false);
            }
            assert_eq!(post_date_label(&tz, i64::MAX, false), None);
            assert_eq!(post_date_label(&tz, 8_210_266_876_799, false), None);
        }
        // The labels in the user's own zone.
        for (ms, known) in values {
            let mut cache = TimeLabelCache::<String>::default();
            for label in [
                local_clock_label(ms),
                local_date_label(ms),
                local_header_time_label(ms),
                local_full_time_label(ms),
                local_day_label(ms),
                cache.header_label(ms),
                cache.clock_label(ms),
                cache.day_label(ms),
                crate::state_rows_model::created_by_text("ava", ms).unwrap_or_default(),
            ] {
                assert_eq!(label.is_empty(), !known, "{ms}");
            }
        }
    }

    #[test]
    fn time_label_cache_stays_bounded_across_long_history() {
        let mut cache = TimeLabelCache::<String>::default();
        for i in 0..(MAX_TIME_LABELS as u64 + 250) {
            let ms = 1_700_000_000_000 + i * 1000;
            let _ = cache.header_label(ms);
            let _ = cache.clock_label(ms);
            let _ = cache.day_label(ms);
        }
        assert!(cache.headers.len() <= MAX_TIME_LABELS);
        assert!(cache.clocks.len() <= MAX_TIME_LABELS);
        assert!(cache.days.len() <= MAX_TIME_LABELS);
    }

    #[test]
    fn only_rows_after_all_others_are_new_at_the_end() {
        let splice = |range, count| RowChange::Splice { range, count };
        assert!(adds_at_end(&splice(9..9, 1), 10));
        // The last one is sent and gets a neighbour in one go.
        assert!(adds_at_end(&splice(8..9, 2), 10));
        // Older history, one replaced, one deleted, one edited.
        assert!(!adds_at_end(&splice(0..0, 5), 15));
        assert!(!adds_at_end(&splice(9..10, 1), 10));
        assert!(!adds_at_end(&splice(9..10, 0), 9));
        assert!(!adds_at_end(&RowChange::Update(9), 10));
    }

    #[test]
    fn rows_that_only_come_or_change_replace_none() {
        let splice = |range, count| RowChange::Splice { range, count };
        // A room that starts again, and one message that goes.
        assert!(replaces_rows(&splice(0..9, 0)));
        assert!(replaces_rows(&splice(3..4, 0)));
        assert!(!replaces_rows(&splice(0..0, 5)));
        assert!(!replaces_rows(&splice(9..9, 1)));
        assert!(!replaces_rows(&RowChange::Update(3)));
    }
}
