//! Rules for state rows in the timeline: the icon of each kind, the bold
//! ranges of a sentence, folding runs of room updates into one row ("4 joined
//! · 2 invited") and the room intro's "Created by" line. Pure, so it can be
//! tested without a window.

use std::ops::Range;

use chrono::{DateTime, Local, TimeZone};
use diddy_core::state_text::{StateContent, StateKind, StateSpan};
use diddy_core::{EventContent, ItemKind, TimelineItem};

use crate::icons::Icon;
use crate::timeline_model::clock_label;

/// Fewer updates in a row are shown as they are.
pub const MIN_UPDATE_RUN: usize = 3;

/// The icon in the avatar column of a state row.
pub fn state_icon(kind: StateKind) -> Icon {
    match kind {
        StateKind::Join => Icon::ArrowGoRight,
        StateKind::Leave | StateKind::Kick | StateKind::Ban | StateKind::Unban => Icon::ArrowGoLeft,
        StateKind::Invite | StateKind::Knock => Icon::ArrowGoRightPlus,
        StateKind::InviteRejected => Icon::ArrowGoRightCross,
        StateKind::NameChange => Icon::Mention,
        StateKind::AvatarChange => Icon::User,
        StateKind::RoomName | StateKind::RoomTopic | StateKind::RoomAvatar => Icon::Hash,
        StateKind::CallStarted | StateKind::CallJoined => Icon::Phone,
        StateKind::CallEnded => Icon::PhoneDown,
        StateKind::Other => Icon::Info,
    }
}

/// The sentence as one string plus the byte ranges of the names to set bold.
pub fn bold_ranges(content: &StateContent) -> (String, Vec<Range<usize>>) {
    let mut text = String::new();
    let mut bold = Vec::new();
    for span in &content.spans {
        match span {
            StateSpan::Text(part) => text.push_str(part),
            StateSpan::Name(name) => {
                bold.push(text.len()..text.len() + name.len());
                text.push_str(name);
            }
        }
    }
    (text, bold)
}

/// Whether a state row takes part in folding: membership and profile changes
/// and changes of the room's name, topic and avatar. Calls and other room
/// settings are shown on their own.
pub fn is_update(kind: StateKind) -> bool {
    !matches!(
        kind,
        StateKind::CallStarted | StateKind::CallJoined | StateKind::CallEnded | StateKind::Other
    )
}

/// A folded run of updates: the items it covers and what to show for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateRun {
    pub range: Range<usize>,
    /// Id of the first item; stable while older history is loaded.
    pub key: String,
    pub summary: String,
}

fn update_kind(item: &TimelineItem) -> Option<StateKind> {
    match &item.kind {
        ItemKind::Event(event) => match &event.content {
            EventContent::State(content) if is_update(content.kind) => Some(content.kind),
            _ => None,
        },
        _ => None,
    }
}

/// Finds runs of at least [`MIN_UPDATE_RUN`] consecutive updates. A message, a
/// call, a day divider or the read marker ends a run, so runs never cross them.
pub fn find_update_runs(items: &[TimelineItem]) -> Vec<UpdateRun> {
    let mut runs = Vec::new();
    let mut start = 0;
    let mut kinds: Vec<StateKind> = Vec::new();
    let mut close = |start: usize, kinds: &mut Vec<StateKind>, end: usize| {
        if kinds.len() >= MIN_UPDATE_RUN {
            runs.push(UpdateRun {
                range: start..end,
                key: items[start].id.clone(),
                summary: summarize_updates(kinds),
            });
        }
        kinds.clear();
    };
    for (ix, item) in items.iter().enumerate() {
        match update_kind(item) {
            Some(kind) => {
                if kinds.is_empty() {
                    start = ix;
                }
                kinds.push(kind);
            }
            None => close(start, &mut kinds, ix),
        }
    }
    close(start, &mut kinds, items.len());
    runs
}

/// "4 joined · 4 invited · 2 left · 2 changes".
pub fn summarize_updates(kinds: &[StateKind]) -> String {
    let (mut joined, mut invited, mut left, mut other) = (0, 0, 0, 0);
    for kind in kinds {
        match kind {
            StateKind::Join => joined += 1,
            StateKind::Invite => invited += 1,
            StateKind::Leave
            | StateKind::Kick
            | StateKind::Ban
            | StateKind::Unban
            | StateKind::InviteRejected => left += 1,
            _ => other += 1,
        }
    }
    let mut parts = Vec::new();
    if joined > 0 {
        parts.push(format!("{joined} joined"));
    }
    if invited > 0 {
        parts.push(format!("{invited} invited"));
    }
    if left > 0 {
        parts.push(format!("{left} left"));
    }
    if other > 0 {
        parts.push(format!(
            "{other} {}",
            if other == 1 { "change" } else { "changes" }
        ));
    }
    parts.join(" · ")
}

/// The run an item belongs to, if any.
pub fn run_at(runs: &[UpdateRun], ix: usize) -> Option<&UpdateRun> {
    runs.iter().find(|run| run.range.contains(&ix))
}

/// "Created by @ava on 9 December 2026 9:43 AM".
pub fn created_by_line<Tz: TimeZone>(creator: &str, time: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    format!(
        "Created by @{creator} on {} {}",
        time.format("%-d %B %Y"),
        clock_label(time)
    )
}

/// [`created_by_line`] for a millisecond timestamp in local time.
pub fn created_by_text(creator: &str, timestamp_ms: u64) -> Option<String> {
    let time = Local
        .timestamp_millis_opt(i64::try_from(timestamp_ms).ok()?)
        .single()?;
    Some(created_by_line(creator, &time))
}

/// The topic, or the sentence the previous client shows when there is none.
pub fn intro_topic(topic: Option<&str>) -> &str {
    match topic {
        Some(topic) => topic,
        None => "This is the beginning of conversation.",
    }
}

/// What the button for an upgraded room says.
pub fn old_room_label(joined: bool) -> &'static str {
    if joined {
        "Open Old Room"
    } else {
        "Join Old Room"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::{EventItem, SendState, UserRef};

    fn item(id: &str, kind: ItemKind) -> TimelineItem {
        TimelineItem {
            id: id.into(),
            kind,
        }
    }

    fn state(id: &str, kind: StateKind) -> TimelineItem {
        let content = EventContent::State(StateContent {
            kind,
            spans: vec![StateSpan::Text("x".into())],
        });
        item(id, ItemKind::Event(event(content)))
    }

    fn event(content: EventContent) -> EventItem {
        EventItem {
            event_id: None,
            transaction_id: None,
            sender: UserRef {
                id: "@a:b".into(),
                name: "a".into(),
                avatar_url: None,
            },
            timestamp_ms: 0,
            is_own: false,
            send_state: SendState::Sent,
            read_receipts: Vec::new(),
            content,
            relations: Default::default(),
        }
    }

    fn message(id: &str) -> TimelineItem {
        item(
            id,
            ItemKind::Event(event(EventContent::Message {
                style: diddy_core::MessageStyle::Text,
                body: "hi".into(),
                formatted_html: None,
                edited: false,
            })),
        )
    }

    #[test]
    fn two_updates_stay_as_they_are() {
        let items = [state("1", StateKind::Join), state("2", StateKind::Join)];
        assert!(find_update_runs(&items).is_empty());
    }

    #[test]
    fn three_updates_fold_into_one_run() {
        let items = [
            state("1", StateKind::Join),
            state("2", StateKind::Invite),
            state("3", StateKind::RoomName),
            message("4"),
        ];
        let runs = find_update_runs(&items);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].range, 0..3);
        assert_eq!(runs[0].key, "1");
        assert_eq!(runs[0].summary, "1 joined · 1 invited · 1 change");
    }

    #[test]
    fn runs_end_at_messages_dividers_and_calls() {
        let divider = item("d", ItemKind::DateDivider { timestamp_ms: 0 });
        let items = [
            state("1", StateKind::Join),
            state("2", StateKind::Join),
            divider,
            state("3", StateKind::Join),
            state("4", StateKind::Join),
            state("5", StateKind::CallStarted),
            state("6", StateKind::Join),
            state("7", StateKind::Join),
            state("8", StateKind::Join),
        ];
        let runs = find_update_runs(&items);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].range, 6..9);
    }

    #[test]
    fn summary_counts_like_the_previous_client() {
        use StateKind::*;
        assert_eq!(
            summarize_updates(&[
                Join, Join, Join, Join, Invite, Invite, NameChange, RoomTopic
            ]),
            "4 joined · 2 invited · 2 changes"
        );
        assert_eq!(summarize_updates(&[Leave, Kick, Ban]), "3 left");
        assert_eq!(summarize_updates(&[RoomAvatar]), "1 change");
    }

    #[test]
    fn names_are_bold_ranges() {
        let content = StateContent {
            kind: StateKind::Invite,
            spans: vec![
                StateSpan::Name("Ava".into()),
                StateSpan::Text(" invited ".into()),
                StateSpan::Name("Leo".into()),
            ],
        };
        let (text, bold) = bold_ranges(&content);
        assert_eq!(text, "Ava invited Leo");
        assert_eq!(bold, vec![0..3, 12..15]);
    }

    #[test]
    fn icons_follow_the_kind() {
        assert_eq!(state_icon(StateKind::Join), Icon::ArrowGoRight);
        assert_eq!(state_icon(StateKind::Kick), Icon::ArrowGoLeft);
        assert_eq!(state_icon(StateKind::Invite), Icon::ArrowGoRightPlus);
        assert_eq!(state_icon(StateKind::RoomTopic), Icon::Hash);
        assert_eq!(state_icon(StateKind::CallStarted), Icon::Phone);
        assert_eq!(state_icon(StateKind::CallJoined), Icon::Phone);
        assert_eq!(state_icon(StateKind::CallEnded), Icon::PhoneDown);
    }

    #[test]
    fn created_by_reads_like_the_previous_client() {
        let time = chrono::Utc.with_ymd_and_hms(2026, 12, 9, 9, 43, 0).unwrap();
        assert_eq!(
            created_by_line("ava", &time),
            "Created by @ava on 9 December 2026 9:43 AM"
        );
    }

    #[test]
    fn intro_texts() {
        assert_eq!(intro_topic(None), "This is the beginning of conversation.");
        assert_eq!(intro_topic(Some("Hello")), "Hello");
        assert_eq!(old_room_label(true), "Open Old Room");
        assert_eq!(old_room_label(false), "Join Old Room");
    }
}
