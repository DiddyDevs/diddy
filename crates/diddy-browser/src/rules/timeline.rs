//! The rows of a room's timeline: day separators, who gets a header, and what
//! changed from one state to the next.

use std::collections::HashSet;

use diddy_i18n::t;

use super::time::{Civil, day_label, header_label};

/// Messages of one sender closer together than this share a header.
pub const GROUP_WINDOW_MS: u64 = 5 * 60 * 1000;

/// Most characters of a message that are laid out: the server allows events of
/// 64 KiB, and shaping all of that in one row would stall the only thread.
const BODY_CHARS: usize = 16_000;

/// What one message says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Text(String),
    /// From a bot, shown quieter.
    Notice(String),
    /// `/me`, shown after the sender's name.
    Emote(String),
    Undecryptable {
        /// The key may still arrive.
        waiting: bool,
    },
    Deleted,
    /// Something this client cannot show, named ("Photo").
    Unsupported(String),
}

/// Where a message of our own is on its way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sending {
    #[default]
    Sent,
    Sending,
    Failed,
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Stays the same while the message changes.
    pub key: String,
    pub sender_id: String,
    pub sender_name: String,
    pub at_ms: u64,
    pub body: Body,
    pub edited: bool,
    pub sending: Sending,
}

/// What one row of the list shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// The room begins here.
    Start,
    Day {
        day: i64,
        label: String,
    },
    Message {
        message: Box<Message>,
        /// With avatar, name and time: the first of a group.
        header: bool,
        /// The words next to the sender's name.
        time: String,
    },
}

impl Row {
    /// What tells this row from the others, over changes to it.
    fn key(&self) -> RowKey<'_> {
        match self {
            Row::Start => RowKey::Start,
            Row::Day { day, .. } => RowKey::Day(*day),
            Row::Message { message, .. } => RowKey::Message(&message.key),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RowKey<'a> {
    Start,
    Day(i64),
    Message(&'a str),
}

/// The text to lay out for a body, clamped.
pub fn clamp_body(text: &str) -> String {
    match text.char_indices().nth(BODY_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// The words of a body that is not text.
pub fn fallback(body: &Body) -> Option<String> {
    match body {
        Body::Text(_) | Body::Notice(_) | Body::Emote(_) => None,
        Body::Undecryptable { waiting: true } => {
            Some(t!("This message is not decrypted yet").to_owned())
        }
        Body::Undecryptable { waiting: false } => Some(t!("Unable to decrypt message").to_owned()),
        Body::Deleted => Some(t!("This message has been deleted").to_owned()),
        Body::Unsupported(kind) => Some(t!(
            "{{kind}} · not shown in the browser yet",
            kind = kind.as_str()
        )),
    }
}

/// The rows for `messages`, oldest first. `local` turns a timestamp into the
/// browser's date and time, `today` is now.
pub fn rows(
    messages: &[Message],
    at_start: bool,
    local: impl Fn(u64) -> Civil,
    today: Civil,
) -> Vec<Row> {
    let mut rows = Vec::with_capacity(messages.len() + 8);
    if at_start {
        rows.push(Row::Start);
    }
    let mut previous: Option<(&Message, i64)> = None;
    let mut days = HashSet::new();
    for message in messages {
        let time = local(message.at_ms);
        let day = time.day_number();
        let new_day = previous.is_none_or(|(_, before)| before != day);
        // A sender's clock that is off must not repeat a separator: rows are
        // told apart by it.
        if new_day && days.insert(day) {
            rows.push(Row::Day {
                day,
                label: day_label(time, today),
            });
        }
        let header = new_day
            || previous.is_none_or(|(before, _)| {
                before.sender_id != message.sender_id
                    || message.at_ms.abs_diff(before.at_ms) > GROUP_WINDOW_MS
            });
        rows.push(Row::Message {
            header,
            time: header_label(time, today),
            message: Box::new(message.clone()),
        });
        previous = Some((message, day));
    }
    rows
}

/// What the list has to be told when its rows change. Positions count in the
/// list as the changes before left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// `removed` rows at `at` make way for `added` new ones.
    Splice {
        at: usize,
        removed: usize,
        added: usize,
    },
    /// The row at `at` says something else and may be of another height.
    Update { at: usize },
}

/// The changes that turn `old` into `new`. Rows that stay are not touched, so
/// that the list keeps its scroll position while older messages arrive above
/// and new ones below.
pub fn changes(old: &[Row], new: &[Row]) -> Vec<Change> {
    let mut changes: Vec<Change> = Vec::new();
    let mut remaining: HashSet<RowKey<'_>> = old.iter().map(Row::key).collect();
    let later: HashSet<RowKey<'_>> = new.iter().map(Row::key).collect();
    let (mut i, mut at) = (0, 0);
    let splice = |changes: &mut Vec<Change>, at: usize, removed: usize, added: usize| {
        match changes.last_mut() {
            // Runs of removals and additions at one place are one splice.
            Some(Change::Splice {
                at: start,
                removed: r,
                added: a,
            }) if *start + *a == at => {
                *r += removed;
                *a += added;
            }
            _ => changes.push(Change::Splice { at, removed, added }),
        }
    };
    while i < old.len() || at < new.len() {
        match (old.get(i), new.get(at)) {
            (Some(before), Some(after)) if before.key() == after.key() => {
                if before != after {
                    changes.push(Change::Update { at });
                }
                remaining.remove(&before.key());
                i += 1;
                at += 1;
            }
            // Gone, or moved further down: it leaves here.
            (Some(before), after)
                if !later.contains(&before.key())
                    || after.is_none_or(|after| remaining.contains(&after.key())) =>
            {
                remaining.remove(&before.key());
                splice(&mut changes, at, 1, 0);
                i += 1;
            }
            (_, Some(_)) => {
                splice(&mut changes, at, 0, 1);
                at += 1;
            }
            (_, None) => break,
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60_000;
    const DAY: u64 = 24 * 60 * MINUTE;

    fn utc(at_ms: u64) -> Civil {
        let minutes = at_ms / MINUTE;
        Civil {
            year: 1970,
            month: 1,
            day: u32::try_from(1 + minutes / 1440).unwrap_or(1),
            hour: u32::try_from(minutes / 60 % 24).unwrap_or(0),
            minute: u32::try_from(minutes % 60).unwrap_or(0),
        }
    }

    fn message(key: &str, sender: &str, at_ms: u64) -> Message {
        Message {
            key: key.into(),
            sender_id: sender.into(),
            sender_name: sender.into(),
            at_ms,
            body: Body::Text(key.into()),
            edited: false,
            sending: Sending::Sent,
        }
    }

    fn shape(rows: &[Row]) -> String {
        rows.iter()
            .map(|row| match row {
                Row::Start => "^".to_owned(),
                Row::Day { label, .. } => format!("[{label}]"),
                Row::Message {
                    message, header, ..
                } => format!("{}{}", if *header { "*" } else { "" }, message.key),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_group_ends_with_the_sender_the_window_or_the_day() {
        let messages = [
            message("a", "@x", MINUTE),
            message("b", "@x", 2 * MINUTE),
            message("c", "@y", 3 * MINUTE),
            message("d", "@y", 3 * MINUTE + GROUP_WINDOW_MS),
            message("e", "@y", 4 * MINUTE + 2 * GROUP_WINDOW_MS),
            message("f", "@y", DAY),
        ];
        let rows = rows(&messages, true, utc, utc(DAY));
        assert_eq!(shape(&rows), "^ [Yesterday] *a b *c d *e [Today] *f");
    }

    #[test]
    fn a_clock_that_is_off_repeats_no_separator() {
        let messages = [
            message("a", "@x", DAY),
            message("b", "@y", 0),
            message("c", "@x", DAY + MINUTE),
        ];
        let rows = rows(&messages, false, utc, utc(DAY));
        assert_eq!(shape(&rows), "[Today] *a [Yesterday] *b *c");
    }

    #[test]
    fn long_bodies_are_clamped() {
        assert_eq!(clamp_body("hi"), "hi");
        let long = "é".repeat(BODY_CHARS + 5);
        assert_eq!(clamp_body(&long).chars().count(), BODY_CHARS + 1);
    }

    #[test]
    fn what_cannot_be_shown_is_named() {
        assert_eq!(fallback(&Body::Text("x".into())), None);
        assert_eq!(
            fallback(&Body::Unsupported("Photo".into())).as_deref(),
            Some("Photo · not shown in the browser yet")
        );
    }

    fn row(key: char, text: u8) -> Row {
        let mut message = message(&key.to_string(), "@x", 0);
        message.body = Body::Text(text.to_string());
        Row::Message {
            message: Box::new(message),
            header: false,
            time: String::new(),
        }
    }

    /// Does what the list does: splices make unmeasured rows, updates measure
    /// again. Every row that was not told of must be as before.
    fn apply(old: &[Row], new: &[Row]) {
        let mut list: Vec<Option<Row>> = old.iter().cloned().map(Some).collect();
        for change in changes(old, new) {
            match change {
                Change::Splice { at, removed, added } => {
                    list.splice(at..at + removed, std::iter::repeat_n(None, added));
                }
                Change::Update { at } => list[at] = None,
            }
        }
        assert_eq!(list.len(), new.len(), "{old:?} -> {new:?}");
        for (kept, row) in list.iter().zip(new) {
            assert!(
                kept.as_ref().is_none_or(|kept| kept == row),
                "{old:?} -> {new:?}"
            );
        }
    }

    /// Every list of up to four of five rows in every order, one of which can
    /// be said in two ways.
    fn lists() -> Vec<Vec<Row>> {
        let mut lists = vec![Vec::new()];
        let mut start = 0;
        for _ in 0..4 {
            let end = lists.len();
            for at in start..end {
                for (key, text) in [('a', 0), ('a', 1), ('b', 0), ('c', 0), ('d', 0), ('e', 0)] {
                    let mut list: Vec<Row> = lists[at].clone();
                    let row = row(key, text);
                    if list.iter().all(|other| other.key() != row.key()) {
                        list.push(row);
                        lists.push(list);
                    }
                }
            }
            start = end;
        }
        lists
    }

    #[test]
    fn the_changes_turn_any_list_into_any_other() {
        let lists = lists();
        for old in &lists {
            for new in &lists {
                apply(old, new);
            }
        }
    }

    #[test]
    fn older_and_newer_messages_leave_the_shown_rows_alone() {
        let old = [row('b', 0), row('c', 0)];
        let new = [row('a', 0), row('b', 0), row('c', 0), row('d', 0)];
        assert_eq!(
            changes(&old, &new),
            [
                Change::Splice {
                    at: 0,
                    removed: 0,
                    added: 1
                },
                Change::Splice {
                    at: 3,
                    removed: 0,
                    added: 1
                },
            ]
        );
    }
}
