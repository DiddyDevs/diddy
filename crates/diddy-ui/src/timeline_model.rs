//! View-model logic for the timeline: pure functions and small state machines,
//! kept apart from GPUI so they can be unit-tested.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use diddy_core::settings::{MessageLayout, MessageSpacing};
use diddy_core::{
    EventContent, EventItem, ItemKind, ReplyState, TimelineDiff, TimelineFilter, TimelineItem,
    UserRef,
};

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
/// and a date divider only shows above a drawn event of its day.
pub fn is_shown(items: &[TimelineItem], ix: usize, filter: &TimelineFilter) -> bool {
    match items.get(ix).map(|item| &item.kind) {
        Some(ItemKind::Event(event)) => filter.shows(event),
        Some(ItemKind::DateDivider { .. }) => items[ix + 1..]
            .iter()
            .take_while(|item| !matches!(item.kind, ItemKind::DateDivider { .. }))
            .any(|item| matches!(&item.kind, ItemKind::Event(event) if filter.shows(event))),
        // Unread messages that have all expired leave no line behind.
        Some(ItemKind::ReadMarker) if filter.expired_before_ms.is_some() => items[ix + 1..]
            .iter()
            .any(|item| matches!(&item.kind, ItemKind::Event(event) if filter.shows(event))),
        Some(_) => true,
        None => false,
    }
}

/// Lookups over a timeline's items, kept in sync with [`apply_diff`] and
/// snapshots so rendering never scans all rows per message.
#[derive(Debug, Default)]
pub struct TimelineIndex {
    event_index: HashMap<String, usize>,
    sender_names: HashMap<String, String>,
    reply_senders: HashSet<String>,
    marker_index: Option<usize>,
}

impl TimelineIndex {
    pub fn clear(&mut self) {
        self.event_index.clear();
        self.sender_names.clear();
        self.reply_senders.clear();
        self.marker_index = None;
    }

    pub fn rebuild(&mut self, items: &[TimelineItem]) {
        self.clear();
        self.index_range(items, 0);
    }

    /// Keeps the index aligned with `items` after `change` was applied.
    /// Pure tail appends update incrementally; splices or in-place updates
    /// rebuild in one pass.
    pub fn on_change(&mut self, items: &[TimelineItem], change: &RowChange) {
        match change {
            RowChange::Splice { range, count }
                if range.start == range.end && range.start + *count == items.len() =>
            {
                self.index_range(items, range.start);
            }
            _ => self.rebuild(items),
        }
    }

    fn index_range(&mut self, items: &[TimelineItem], start: usize) {
        for (ix, item) in items.iter().enumerate().skip(start) {
            match &item.kind {
                ItemKind::Event(event) => {
                    if let Some(id) = &event.event_id {
                        self.event_index.insert(id.clone(), ix);
                    }
                    self.sender_names
                        .insert(event.sender.id.clone(), event.sender.name.clone());
                    if let Some(reply) = &event.relations.in_reply_to
                        && let ReplyState::Ready { sender_id, .. } = &reply.state
                    {
                        self.reply_senders.insert(sender_id.clone());
                    }
                }
                ItemKind::ReadMarker => {
                    self.marker_index = Some(ix);
                }
                ItemKind::DateDivider { .. } | ItemKind::TimelineStart => {}
            }
        }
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

    pub fn marker_index(&self) -> Option<usize> {
        self.marker_index
    }
}

pub fn group_gap(default_gap: f32, spacing: MessageSpacing) -> f32 {
    (default_gap + spacing.pixels() - MessageSpacing::default().pixels()).max(0.)
}

pub fn row_padding_top(layout: MessageLayout, group_start: bool) -> f32 {
    if layout == MessageLayout::Bubble && !group_start {
        0.
    } else {
        4.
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
    /// The name at the start of the header and the time at its end (Bubble);
    /// otherwise the time follows the name.
    pub header_spread: bool,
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
            header_spread: false,
            bubble: false,
            bubble_points: false,
        },
        MessageLayout::Compact => RowLayout {
            avatar_column: false,
            header_above: false,
            header_spread: false,
            bubble: false,
            bubble_points: false,
        },
        MessageLayout::Bubble => RowLayout {
            avatar_column: true,
            header_above: group_start,
            header_spread: true,
            bubble: true,
            bubble_points: group_start,
        },
    }
}

/// Where a message's text starts, from the row's left padding: after the
/// avatar column, or after Compact's column and the 8 px beside it.
pub fn body_indent(layout: MessageLayout, avatar_gutter: f32) -> f32 {
    match layout {
        MessageLayout::Compact => COMPACT_COLUMN + 8.,
        MessageLayout::Modern | MessageLayout::Bubble => avatar_gutter,
    }
}

/// Whether the event at `ix` starts a group, i.e. shows avatar and name.
/// Only plain messages are grouped; state lines and virtual items stand alone.
/// Hidden events in between do not count.
pub fn is_group_start(items: &[TimelineItem], ix: usize, filter: &TimelineFilter) -> bool {
    let Some(ItemKind::Event(event)) = items.get(ix).map(|item| &item.kind) else {
        return true;
    };
    let previous = items[..ix]
        .iter()
        .rev()
        .find(|item| !matches!(&item.kind, ItemKind::Event(e) if !filter.shows(e)));
    let Some(ItemKind::Event(previous)) = previous.map(|item| &item.kind) else {
        return true;
    };
    let groupable = |content: &EventContent| !matches!(content, EventContent::State(_));
    // A reply, and a thread's reply with its "Thread" row, starts its own
    // group: the bend of its quote needs the sender's avatar.
    !(event.relations.in_reply_to.is_none()
        && event.relations.thread_root.is_none()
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
/// avatar of `avatar` px.
pub fn quote_geometry(indent: f32, avatar: f32) -> QuoteGeometry {
    let left = avatar / 2. + 2.;
    QuoteGeometry {
        bend_left: left,
        bend_top: 10.,
        bend_width: (indent - 4. - left).max(4.),
        bend_height: 12.,
    }
}

/// The newest event the server knows, to point the read receipt at.
pub fn latest_event_id(items: &[TimelineItem]) -> Option<&str> {
    items.iter().rev().find_map(|item| match &item.kind {
        ItemKind::Event(event) => event.event_id.as_deref(),
        _ => None,
    })
}

/// An incoming event in an inactive window must stay unread. A direct
/// interaction can acknowledge the live tail even without a focus event.
pub fn read_target<'a>(
    items: &'a [TimelineItem],
    last_requested: Option<&str>,
    at_live_end: bool,
    covered: bool,
    engaged: bool,
) -> Option<&'a str> {
    if !at_live_end || covered || !engaged {
        return None;
    }
    latest_event_id(items).filter(|id| Some(*id) != last_requested)
}

/// Whether the "New Messages" marker at `ix` shows: not above one's own
/// message, since the user has surely read what they wrote themselves.
pub fn read_marker_visible(items: &[TimelineItem], ix: usize) -> bool {
    let next_event = items.iter().skip(ix + 1).find_map(|item| match &item.kind {
        ItemKind::Event(event) => Some(event),
        _ => None,
    });
    next_event.is_some_and(|event| !event.is_own)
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

/// How often the typing dots are drawn. Each frame of theirs draws the whole
/// room view again, so they must not ask for every display frame (60 to 144 a
/// second); at this rate a dot's opacity moves by 0.05 per frame at most, which
/// still reads as a smooth pulse.
pub const TYPING_DOTS_FPS: f32 = 20.;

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

/// Whether "Jump to Unread" and "Mark as Read" float over the list: the room
/// has unread messages and the "New Messages" marker is not on screen, either
/// not loaded or above the first visible row.
pub fn unread_chips_visible(
    unread: bool,
    marker: impl FnOnce() -> Option<usize>,
    first_visible: usize,
) -> bool {
    unread && marker().is_none_or(|marker| marker < first_visible)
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
pub fn clock_label<Tz: TimeZone>(time: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    clock_label_with(time, HOUR24.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn clock_label_with<Tz: TimeZone>(time: &DateTime<Tz>, hour24: bool) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if hour24 {
        time.format("%H:%M").to_string()
    } else {
        time.format("%-I:%M %p").to_string()
    }
}

pub fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    match today.signed_duration_since(date).num_days() {
        0 => diddy_i18n::t!("Today").to_owned(),
        1 => diddy_i18n::t!("Yesterday").to_owned(),
        _ => diddy_core::dates::long_date(date.year(), date.month(), date.day()),
    }
}

/// The date as the user's date format writes it (default `D MMM YYYY`).
pub fn short_date_label(date: NaiveDate, pattern: &str) -> String {
    diddy_core::settings::format_date(
        pattern,
        date.year(),
        date.month(),
        date.day(),
        date.weekday().num_days_from_sunday(),
    )
}

/// The time next to a sender's name: just the clock for today, "Yesterday
/// 9:43 AM" for yesterday and "5 Dec 2026 9:43 AM" for older messages.
pub fn header_time_label<Tz: TimeZone>(
    time: &DateTime<Tz>,
    today: NaiveDate,
    hour24: bool,
    date_format: &str,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let clock = clock_label_with(time, hour24);
    let date = time.date_naive();
    match today.signed_duration_since(date).num_days() {
        0 => clock,
        1 => diddy_i18n::t!("Yesterday {{clock}}", clock = clock).to_owned(),
        _ => format!("{} {clock}", short_date_label(date, date_format)),
    }
}

/// The tooltip of a header time: the full date, then the time with seconds.
pub fn full_time_label<Tz: TimeZone>(time: &DateTime<Tz>, hour24: bool, date_format: &str) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let seconds = if hour24 { "%H:%M:%S" } else { "%-I:%M:%S %p" };
    format!(
        "{}\n{}",
        short_date_label(time.date_naive(), date_format),
        time.format(seconds)
    )
}

fn local_time(timestamp_ms: u64) -> Option<DateTime<Local>> {
    Local
        .timestamp_millis_opt(i64::try_from(timestamp_ms).ok()?)
        .single()
}

pub fn local_clock_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| clock_label(&time))
}

/// The date of a moment, in the user's date format.
pub fn local_date_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| {
        short_date_label(time.date_naive(), &date_format())
    })
}

/// The header time of a message: see [`header_time_label`].
pub fn local_header_time_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| {
        header_time_label(
            &time,
            Local::now().date_naive(),
            HOUR24.load(std::sync::atomic::Ordering::Relaxed),
            &date_format(),
        )
    })
}

/// The time of a state line or a thread message: the same words as a
/// message header.
pub fn local_message_time_label(timestamp_ms: u64) -> String {
    local_header_time_label(timestamp_ms)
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
/// does not call `Local::now()` or lock `DATE_FORMAT` for every message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeContext {
    today: NaiveDate,
    hour24: bool,
    date_format: String,
    /// "Today" and the month names are in this language.
    language: String,
}

impl TimeContext {
    pub fn now() -> Self {
        Self {
            today: Local::now().date_naive(),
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

    pub fn day_label(&self, timestamp_ms: u64) -> String {
        local_time(timestamp_ms)
            .map_or_else(String::new, |time| day_label(time.date_naive(), self.today))
    }
}

/// Formatted timestamp labels for a view, cleared automatically when the date,
/// clock mode, date format or language changes.
#[derive(Debug, Default)]
pub struct TimeLabelCache<S> {
    context: Option<TimeContext>,
    headers: HashMap<u64, S>,
    days: HashMap<u64, S>,
}

impl<S: Clone + From<String>> TimeLabelCache<S> {
    pub fn clear(&mut self) {
        self.headers.clear();
        self.days.clear();
    }

    /// Snapshots today's date and the clock, date and language settings once for a frame,
    /// discarding cached labels if any of them changed.
    pub fn sync(&mut self, context: TimeContext) {
        if self.context.as_ref() != Some(&context) {
            self.headers.clear();
            self.days.clear();
            self.context = Some(context);
        }
    }

    pub fn header_label(&mut self, timestamp_ms: u64) -> S {
        if let Some(label) = self.headers.get(&timestamp_ms) {
            return label.clone();
        }
        let context = self.context.get_or_insert_with(TimeContext::now);
        let label = S::from(context.header_time_label(timestamp_ms));
        self.headers.insert(timestamp_ms, label.clone());
        label
    }

    pub fn day_label(&mut self, timestamp_ms: u64) -> S {
        if let Some(label) = self.days.get(&timestamp_ms) {
            return label.clone();
        }
        let context = self.context.get_or_insert_with(TimeContext::now);
        let label = S::from(context.day_label(timestamp_ms));
        self.days.insert(timestamp_ms, label.clone());
        label
    }
}

pub fn local_day_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| {
        day_label(time.date_naive(), Local::now().date_naive())
    })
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
}

/// The line shown, with a Retry button, where loading failed instead of a
/// spinner that never ends or a scroll that just stops.
pub fn load_failure_text(failure: LoadFailure, thread: bool) -> &'static str {
    match (failure, thread) {
        (LoadFailure::Open, false) => diddy_i18n::t!("Could not load this room."),
        (LoadFailure::Open, true) => diddy_i18n::t!("Could not load this thread."),
        (LoadFailure::History, false) => diddy_i18n::t!("Could not load older messages."),
        (LoadFailure::History, true) => diddy_i18n::t!("Could not load older replies."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                        event_id: "$parent".into(),
                        state: ReplyState::Ready {
                            sender: "Parent".into(),
                            sender_id: who.into(),
                            sender_avatar: None,
                            snippet: "hi".into(),
                            sent_ms: 0,
                        },
                    }),
                    ..Default::default()
                },
                read_receipts: Vec::new(),
                category: Default::default(),
                card: None,
                card_action: false,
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
        assert_eq!(index.marker_index(), Some(1));

        // Incremental tail append updates sender name and event index.
        let change = apply_diff(
            &mut items,
            TimelineDiff::PushBack(make("$3", "@a:x", "Latest Alice", None)),
        )
        .unwrap();
        index.on_change(&items, &change);
        assert_eq!(index.event_at("$3"), Some(3));
        assert_eq!(index.sender_name("@a:x"), Some("Latest Alice"));
        assert_eq!(index.marker_index(), Some(1));

        // Removal shifts indices and rebuilds cleanly.
        let change = apply_diff(&mut items, TimelineDiff::Remove { index: 1 }).unwrap();
        index.on_change(&items, &change);
        assert_eq!(index.marker_index(), None);
        assert_eq!(index.event_at("$2"), Some(1));
        assert_eq!(index.event_at("$3"), Some(2));
    }

    #[test]
    fn time_label_cache_invalidates_when_format_or_day_changes() {
        let mut cache: TimeLabelCache<String> = TimeLabelCache::default();
        let day1 = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let day2 = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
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
            today: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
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
        assert!(!modern.header_spread);
        assert!(!row_layout(MessageLayout::Modern, false).header_above);

        let compact = row_layout(MessageLayout::Compact, true);
        assert!(!compact.avatar_column && !compact.header_above && !compact.bubble);

        let bubble = row_layout(MessageLayout::Bubble, true);
        assert!(bubble.avatar_column && bubble.header_above && bubble.header_spread);
        assert!(bubble.bubble && bubble.bubble_points);
        let follow_up = row_layout(MessageLayout::Bubble, false);
        assert!(follow_up.bubble && !follow_up.bubble_points && !follow_up.header_above);
    }

    #[test]
    fn only_bubble_follow_ups_drop_the_top_padding() {
        for layout in [MessageLayout::Modern, MessageLayout::Compact] {
            assert_eq!(row_padding_top(layout, true), 4.);
            assert_eq!(row_padding_top(layout, false), 4.);
        }
        assert_eq!(row_padding_top(MessageLayout::Bubble, true), 4.);
        assert_eq!(row_padding_top(MessageLayout::Bubble, false), 0.);
    }

    #[test]
    fn compact_text_starts_after_its_column() {
        assert_eq!(body_indent(MessageLayout::Modern, 54.), 54.);
        assert_eq!(body_indent(MessageLayout::Bubble, 54.), 54.);
        assert_eq!(
            body_indent(MessageLayout::Compact, 54.),
            COMPACT_COLUMN + 8.
        );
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
    use chrono::Utc;
    use diddy_core::EventCategory;
    use diddy_core::{EventItem, MessageStyle, SendState};

    fn user(name: &str) -> UserRef {
        UserRef {
            id: format!("@{name}:example.org"),
            name: name.into(),
            avatar_url: None,
        }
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
                relations: Default::default(),
            }),
        }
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
        let items = [text("a", "al", 0), text("b", "al", 1)];
        assert_eq!(read_target(&items, None, true, false, false), None);
        assert_eq!(read_target(&items, None, false, false, true), None);
        assert_eq!(read_target(&items, None, true, true, true), None);
        assert_eq!(read_target(&items, None, true, false, true), Some("$b"));
        assert_eq!(read_target(&items, Some("$b"), true, false, true), None);
        assert_eq!(
            read_target(&items, Some("$a"), true, false, true),
            Some("$b")
        );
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
    fn the_unread_marker_hides_above_own_messages_and_at_the_end() {
        let marker = TimelineItem {
            id: "m".into(),
            kind: ItemKind::ReadMarker,
        };
        let mut own = text("b", "me", 1);
        if let ItemKind::Event(event) = &mut own.kind {
            event.is_own = true;
        }
        let items = vec![text("a", "al", 0), marker.clone(), text("c", "bo", 2)];
        assert!(read_marker_visible(&items, 1));
        let items = vec![text("a", "al", 0), marker.clone(), own];
        assert!(!read_marker_visible(&items, 1));
        // Nothing after it: nothing unread to point at.
        assert!(!read_marker_visible(&[text("a", "al", 0), marker], 1));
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
        assert_eq!(TYPING_PILL_RISE, Duration::from_millis(160));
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
                assert!(change <= 0.05 + 1e-4, "{change} at {phase} for dot {dot}");
            }
        }
    }

    #[test]
    fn unread_chips_show_while_the_marker_is_out_of_sight() {
        assert!(!unread_chips_visible(
            false,
            || panic!("read rooms need no marker scan"),
            0
        ));
        assert!(unread_chips_visible(true, || None, 0));
        assert!(unread_chips_visible(true, || Some(2), 5));
        assert!(!unread_chips_visible(true, || Some(5), 5));
        assert!(!unread_chips_visible(true, || Some(9), 5));
    }

    #[test]
    fn time_and_day_labels() {
        let time = Utc.with_ymd_and_hms(2026, 12, 3, 14, 5, 9).unwrap();
        assert_eq!(clock_label_with(&time, true), "14:05");
        assert_eq!(clock_label_with(&time, false), "2:05 PM");

        let day = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        assert_eq!(day_label(day, day), "Today");
        assert_eq!(day_label(day, day.succ_opt().unwrap()), "Yesterday");
        assert_eq!(
            day_label(day, NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()),
            "3 December 2026"
        );
    }

    #[test]
    fn header_time_names_yesterday_and_older_dates() {
        let time = Utc.with_ymd_and_hms(2026, 12, 5, 9, 43, 7).unwrap();
        let on = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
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
        let wide = quote_geometry(54., 36.);
        assert_eq!((wide.bend_left, wide.bend_width), (20., 30.));
        // A narrower avatar column shortens it but never to nothing.
        assert_eq!(quote_geometry(36., 28.).bend_width, 16.);
        assert_eq!(quote_geometry(10., 36.).bend_width, 4.);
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
        assert_ne!(
            load_failure_text(LoadFailure::Open, true),
            load_failure_text(LoadFailure::History, true)
        );
    }
}
