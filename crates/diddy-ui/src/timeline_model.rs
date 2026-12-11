//! View-model logic for the timeline: pure functions and small state machines,
//! kept apart from GPUI so they can be unit-tested.

use std::ops::Range;
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use diddy_core::{EventContent, ItemKind, TimelineDiff, TimelineFilter, TimelineItem, UserRef};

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
        Some(_) => true,
        None => false,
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
    !(groupable(&event.content)
        && groupable(&previous.content)
        && previous.sender.id == event.sender.id
        && event.timestamp_ms.abs_diff(previous.timestamp_ms) <= GROUP_WINDOW_MS)
}

/// Receipts to show as avatars plus how many more there are.
pub fn summarise_receipts(users: &[UserRef], max: usize) -> (&[UserRef], usize) {
    let shown = users.len().min(max);
    (&users[..shown], users.len() - shown)
}

/// "X is typing…" line, or `None` if nobody is typing.
pub fn typing_text(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(format!("{one} is typing…")),
        [a, b] => Some(format!("{a} and {b} are typing…")),
        _ => Some("Several people are typing…".to_owned()),
    }
}

/// Whether times are shown on a 24-hour clock (the setting; the previous
/// client defaults to 12 hours). Set from the settings by [`set_24_hour_clock`].
static HOUR24: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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

/// The date format of message times (Settings → Chat → Date Format), in the
/// previous client's day.js tokens. Set by [`set_date_format`].
static DATE_FORMAT: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

pub fn set_date_format(pattern: &str) {
    if let Ok(mut format) = DATE_FORMAT.write()
        && *format != pattern
    {
        pattern.clone_into(&mut format);
    }
}

/// The time next to a message, like the previous client: the clock alone
/// today, "Yesterday" and the clock yesterday, otherwise the date in
/// `pattern` and the clock.
pub fn message_time_label(date: NaiveDate, today: NaiveDate, clock: &str, pattern: &str) -> String {
    match today.signed_duration_since(date).num_days() {
        0 => clock.to_owned(),
        1 => format!("Yesterday {clock}"),
        _ => {
            let pattern = if pattern.is_empty() {
                diddy_core::settings::DATE_FORMAT_DEFAULT
            } else {
                pattern
            };
            let date = diddy_core::settings::format_date(
                pattern,
                date.year(),
                date.month(),
                date.day(),
                date.weekday().num_days_from_sunday(),
            );
            format!("{date} {clock}")
        }
    }
}

/// Label of a date divider relative to `today`.
pub fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    match today.signed_duration_since(date).num_days() {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => date.format("%A, %-d %B %Y").to_string(),
    }
}

fn local_time(timestamp_ms: u64) -> Option<DateTime<Local>> {
    Local
        .timestamp_millis_opt(i64::try_from(timestamp_ms).ok()?)
        .single()
}

pub fn local_clock_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| clock_label(&time))
}

/// [`message_time_label`] for an event, in local time.
pub fn local_message_time_label(timestamp_ms: u64) -> String {
    local_time(timestamp_ms).map_or_else(String::new, |time| {
        let pattern = DATE_FORMAT.read().map(|f| f.clone()).unwrap_or_default();
        message_time_label(
            time.date_naive(),
            Local::now().date_naive(),
            &clock_label(&time),
            &pattern,
        )
    })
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

#[cfg(test)]
mod tests {
    use super::*;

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
                spans: vec![diddy_core::state_text::StateSpan::Text("joined".into())],
            });
        }
        item
    }

    const ALL: &TimelineFilter = &TimelineFilter {
        hide_membership: false,
        hide_profile: false,
        show_hidden: true,
    };

    fn ids(items: &[TimelineItem]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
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
            typing_text(&names(&["Alice"])).as_deref(),
            Some("Alice is typing…")
        );
        assert_eq!(
            typing_text(&names(&["Alice", "Bob"])).as_deref(),
            Some("Alice and Bob are typing…")
        );
        assert_eq!(
            typing_text(&names(&["A", "B", "C"])).as_deref(),
            Some("Several people are typing…")
        );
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
            "Thursday, 3 December 2026"
        );
    }

    #[test]
    fn message_times_follow_the_date_format() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        let next = |n| day + chrono::Days::new(n);
        assert_eq!(
            message_time_label(day, day, "2:05 PM", "YYYY-MM-DD"),
            "2:05 PM"
        );
        assert_eq!(
            message_time_label(day, next(1), "2:05 PM", "YYYY-MM-DD"),
            "Yesterday 2:05 PM"
        );
        assert_eq!(
            message_time_label(day, next(2), "14:05", "DD/MM/YYYY"),
            "03/12/2026 14:05"
        );
        assert_eq!(
            message_time_label(day, next(30), "14:05", ""),
            "3 Dec 2026 14:05"
        );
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
}
