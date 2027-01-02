//! Rules for state rows in the timeline: the icon of each kind, the bold
//! ranges of a sentence, folding runs of room updates into one row ("4 joined
//! · 2 invited"), the room intro's "Created by" line and sizes, and the
//! placeholder rows while history loads. Pure, so it can be
//! tested without a window.

use std::collections::HashSet;
use std::ops::Range;

use diddy_core::state_text::{StateContent, StateKind, StateSpan};
use diddy_core::{EventContent, ItemKind, TimelineDiff, TimelineFilter, TimelineItem};
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;

use crate::icons::Icon;
use crate::timeline_model::{clock_label, parts, time_in};
use diddy_i18n::t;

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
    for span in content.spans() {
        match span {
            StateSpan::Text(part) => text.push_str(&part),
            StateSpan::Name(name) => {
                bold.push(text.len()..text.len() + name.len());
                text.push_str(&name);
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
    /// The updates it counts, for [`summarize_updates`] when it is drawn.
    pub kinds: Vec<StateKind>,
}

/// What an item means for folding: an update of this kind, an event the
/// settings hide (skipped, it neither counts nor ends a run) or anything else
/// (ends a run).
#[derive(PartialEq, Eq)]
enum Fold {
    Update(StateKind),
    Hidden,
    Break,
}

fn fold_of(item: &TimelineItem, filter: &TimelineFilter) -> Fold {
    match &item.kind {
        ItemKind::Event(event) if !filter.shows(event) => Fold::Hidden,
        // Not drawn; the line above the unread messages is given as a row.
        ItemKind::ReadMarker => Fold::Hidden,
        ItemKind::Event(event) => match &event.content {
            EventContent::State(content) if is_update(content.kind) => Fold::Update(content.kind),
            _ => Fold::Break,
        },
        _ => Fold::Break,
    }
}

/// Called before applying each diff. Appending ordinary messages cannot
/// change an existing run, and receipt edits usually leave folding intact.
/// Changes that shift row indices always require a fresh pass.
pub fn affects_runs(items: &[TimelineItem], diff: &TimelineDiff, filter: &TimelineFilter) -> bool {
    let update = |item: &TimelineItem| matches!(fold_of(item, filter), Fold::Update(_));
    match diff {
        TimelineDiff::PushBack(item) => update(item),
        TimelineDiff::Append(items) => items.iter().any(update),
        TimelineDiff::Set { index, item } => items.get(*index).is_some_and(|old| {
            let fold = fold_of(item, filter);
            fold != fold_of(old, filter) || (matches!(fold, Fold::Update(_)) && old.id != item.id)
        }),
        _ => true,
    }
}

/// Finds runs of at least [`MIN_UPDATE_RUN`] consecutive updates among the
/// events `filter` shows. A message, a call or a day divider ends a run, so
/// runs never cross them, and neither do they cross the "New Messages" line
/// above row `line`; hidden events in between are skipped. A run starts and
/// ends at an update it counts.
pub fn find_update_runs(
    items: &[TimelineItem],
    filter: &TimelineFilter,
    line: Option<usize>,
) -> Vec<UpdateRun> {
    let mut runs = Vec::new();
    let mut start = 0;
    let mut end = 0;
    let mut kinds: Vec<StateKind> = Vec::new();
    let mut close = |start: usize, end: usize, kinds: &mut Vec<StateKind>| {
        if kinds.len() >= MIN_UPDATE_RUN {
            runs.push(UpdateRun {
                range: start..end,
                key: items[start].id.clone(),
                kinds: kinds.clone(),
            });
        }
        kinds.clear();
    };
    for (ix, item) in items.iter().enumerate() {
        if line == Some(ix) {
            close(start, end, &mut kinds);
        }
        match fold_of(item, filter) {
            Fold::Update(kind) => {
                if kinds.is_empty() {
                    start = ix;
                }
                kinds.push(kind);
                end = ix + 1;
            }
            Fold::Hidden => {}
            Fold::Break => close(start, end, &mut kinds),
        }
    }
    close(start, end, &mut kinds);
    runs
}

/// How many rows with an event the list draws, counted from the newest and only up to `limit`: a
/// run of updates is one, however many it folds, and what the settings hide is none.
pub fn rows_up_to(
    items: &[TimelineItem],
    filter: &TimelineFilter,
    runs: &[UpdateRun],
    limit: usize,
) -> usize {
    let has_row = |ix: usize| match &items[ix].kind {
        ItemKind::Event(event) => {
            filter.shows(event) && run_at(runs, ix).is_none_or(|run| run.range.start == ix)
        }
        _ => false,
    };
    (0..items.len())
        .rev()
        .filter(|&ix| has_row(ix))
        .take(limit)
        .count()
}

/// "4 joined · 4 invited · 2 left · 2 changes".
pub fn summarize_updates(kinds: &[StateKind]) -> String {
    let (mut joined, mut invited, mut asked, mut left, mut other) = (0, 0, 0, 0, 0);
    for kind in kinds {
        match kind {
            StateKind::Join => joined += 1,
            StateKind::Invite => invited += 1,
            StateKind::Knock => asked += 1,
            StateKind::Leave
            | StateKind::Kick
            | StateKind::Ban
            | StateKind::Unban
            | StateKind::InviteRejected => left += 1,
            _ => other += 1,
        }
    }
    let other = u64::try_from(other).unwrap_or(u64::MAX);
    let mut parts = Vec::new();
    if joined > 0 {
        parts.push(diddy_i18n::t!("{{joined}} joined", joined = joined).to_owned());
    }
    if invited > 0 {
        parts.push(diddy_i18n::t!("{{invited}} invited", invited = invited).to_owned());
    }
    if asked > 0 {
        parts.push(diddy_i18n::t!("{{asked}} asked to join", asked = asked).to_owned());
    }
    if left > 0 {
        parts.push(diddy_i18n::t!("{{left}} left", left = left).to_owned());
    }
    if other > 0 {
        parts.push(
            diddy_i18n::tn!(
                "{{changes}} change",
                "{{changes}} changes",
                other,
                changes = other
            )
            .to_owned(),
        );
    }
    parts.join(" · ")
}

/// The run an item belongs to, if any.
pub fn run_at(runs: &[UpdateRun], ix: usize) -> Option<&UpdateRun> {
    // find_update_runs emits disjoint ranges in timeline order.
    let index = runs.partition_point(|run| run.range.end <= ix);
    runs.get(index).filter(|run| run.range.start <= ix)
}

/// The run row `ix` is in and whether it is unfolded. Every row of a run asks in
/// every frame and a run lists all its updates, so the run is lent, not copied.
pub fn run_row<'a>(
    runs: &'a [UpdateRun],
    open: &HashSet<String>,
    ix: usize,
) -> Option<(&'a UpdateRun, bool)> {
    let run = run_at(runs, ix)?;
    Some((run, open.contains(&run.key)))
}

/// "Created by @ava on 9 December 2026 9:43 AM".
pub fn created_by_line(creator: &str, time: &ZonedDateTime) -> String {
    diddy_i18n::t!(
        "Created by @{{creator}} on {{date}} {{clock}}",
        creator = creator,
        date = long_date(time),
        clock = clock_label(time)
    )
}

fn long_date(time: &ZonedDateTime) -> String {
    let (year, month, day) = parts(time.date());
    diddy_core::dates::long_date(year, month, day)
}

pub fn created_by_name_range(line: &str, creator: &str) -> std::ops::Range<usize> {
    let name = format!("@{creator}");
    let start = line.find(&name).unwrap_or(0);
    start..start + name.len()
}

/// [`created_by_line`] for a millisecond timestamp in local time.
pub fn created_by_text(creator: &str, timestamp_ms: u64) -> Option<String> {
    let time = time_in(timestamp_ms, &TimeZone::system())?;
    Some(created_by_line(creator, &time))
}

/// The headline at the start of a room.
pub fn intro_title(name: &str, is_direct: bool) -> String {
    if is_direct {
        name.to_owned()
    } else {
        t!("Welcome to {{name}}", name = name)
    }
}

/// The line under [`intro_title`].
pub fn intro_line(name: &str, is_direct: bool) -> String {
    if is_direct {
        t!(
            "This is where your conversation with {{name}} begins.",
            name = name
        )
    } else {
        t!("This is the beginning of the room.").to_owned()
    }
}

pub const TIMELINE_END_PADDING: f32 = 24.;

/// Space below row `ix` of `len` rows: [`TIMELINE_END_PADDING`] under the
/// last one, whatever it draws, and none elsewhere.
pub fn row_bottom_padding(ix: usize, len: usize) -> f32 {
    if ix + 1 == len {
        TIMELINE_END_PADDING
    } else {
        0.
    }
}

/// What the button for an upgraded room says.
pub fn old_room_label(joined: bool) -> &'static str {
    if joined {
        t!("Open Old Room")
    } else {
        t!("Join Old Room")
    }
}

pub mod intro {
    pub const AVATAR: f32 = 72.;
    /// The corner of a room's avatar.
    pub const ROOM_RADIUS: f32 = 18.;
    /// The space above and below.
    pub const TOP: f32 = 48.;
    pub const BOTTOM: f32 = 16.;
    /// In line with the avatars of the messages.
    pub const LEFT: f32 = 20.;
    pub const RIGHT: f32 = 16.;
}

/// The corner of the intro's avatar: a direct chat shows a person, and people
/// are round everywhere (`None`), a room a rounded square.
pub fn intro_avatar_radius(is_direct: bool) -> Option<f32> {
    (!is_direct).then_some(intro::ROOM_RADIUS)
}

/// Placeholder messages above the first one while older history loads.
pub const SKELETON_ROWS: usize = 3;

/// Placeholder messages while a room opens: enough to fill a tall window.
pub const OPENING_ROWS: usize = 12;

/// Bar widths of one placeholder message: the name and the lines of the
/// message below, the second one zero for a message of one line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkeletonRow {
    pub name: f32,
    pub message: [f32; 2],
}

pub fn skeleton_row(n: usize) -> SkeletonRow {
    const NAMES: [f32; 4] = [96., 72., 120., 84.];
    const MESSAGES: [[f32; 2]; 4] = [[320., 0.], [440., 260.], [180., 0.], [380., 140.]];
    SkeletonRow {
        name: NAMES[n % NAMES.len()],
        message: MESSAGES[n % MESSAGES.len()],
    }
}

/// Whether a placeholder of the Messenger layout is on our side.
pub fn skeleton_is_own(n: usize) -> bool {
    n % 3 == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::state_text::StateSentence;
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
            sentence: StateSentence::NoChange,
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
            category: Default::default(),
            is_state: false,
            mentions_me: false,
            card: None,
            card_action: false,
            trust: None,
            turns_on_encryption: false,
            encrypted: false,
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
    fn only_reuse_runs_when_folds_and_keys_stay_the_same() {
        let items = [state("1", StateKind::Join), message("2")];
        let affects = |diff| affects_runs(&items, &diff, &TimelineFilter::SHOW_ALL);
        let set = |index, item| TimelineDiff::Set { index, item };
        assert!(!affects(set(0, state("1", StateKind::Join))));
        assert!(affects(set(0, state("new", StateKind::Join))));
        assert!(affects(set(0, state("1", StateKind::Leave))));
        assert!(affects(set(0, message("1"))));
        assert!(!affects(set(1, message("edited"))));
        assert!(!affects(TimelineDiff::PushBack(message("3"))));
        assert!(affects(TimelineDiff::PushFront(message("3"))));
        assert!(affects(TimelineDiff::Append(vec![
            message("3"),
            state("4", StateKind::Join)
        ])));
    }

    #[test]
    fn run_lookup_handles_gaps_and_exclusive_ends() {
        let items = [
            message("a"),
            state("1", StateKind::Join),
            state("2", StateKind::Join),
            state("3", StateKind::Join),
            message("b"),
            state("4", StateKind::Join),
            state("5", StateKind::Join),
            state("6", StateKind::Join),
        ];
        let runs = find_update_runs(&items, &TimelineFilter::SHOW_ALL, None);
        for ix in 0..=items.len() {
            assert_eq!(
                run_at(&runs, ix),
                runs.iter().find(|run| run.range.contains(&ix))
            );
        }
    }

    #[test]
    fn the_rows_of_a_run_share_it_and_follow_its_key() {
        let items = [
            message("a"),
            state("1", StateKind::Join),
            state("2", StateKind::Join),
            state("3", StateKind::Join),
        ];
        let runs = find_update_runs(&items, &TimelineFilter::SHOW_ALL, None);
        let mut open = HashSet::new();
        assert_eq!(run_row(&runs, &open, 0), None);
        for ix in 1..items.len() {
            let (run, unfolded) = run_row(&runs, &open, ix).unwrap();
            assert!(std::ptr::eq(run, &runs[0]));
            assert!(!unfolded);
        }
        open.insert("1".to_owned());
        assert_eq!(run_row(&runs, &open, 3), Some((&runs[0], true)));
    }

    #[test]
    fn two_updates_stay_as_they_are() {
        let items = [state("1", StateKind::Join), state("2", StateKind::Join)];
        assert!(find_update_runs(&items, &TimelineFilter::SHOW_ALL, None).is_empty());
    }

    #[test]
    fn three_updates_fold_into_one_run() {
        let items = [
            state("1", StateKind::Join),
            state("2", StateKind::Invite),
            state("3", StateKind::RoomName),
            message("4"),
        ];
        let runs = find_update_runs(&items, &TimelineFilter::SHOW_ALL, None);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].range, 0..3);
        assert_eq!(runs[0].key, "1");
        assert_eq!(
            summarize_updates(&runs[0].kinds),
            "1 joined · 1 invited · 1 change"
        );
        // Somebody waits for an answer: not one of the other changes.
        assert_eq!(
            summarize_updates(&[StateKind::Join, StateKind::Knock]),
            "1 joined · 1 asked to join"
        );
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
        let runs = find_update_runs(&items, &TimelineFilter::SHOW_ALL, None);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].range, 6..9);
    }

    #[test]
    fn a_run_does_not_cross_the_line_above_unread_updates() {
        let mut items: Vec<_> = (0..6)
            .map(|n| state(&n.to_string(), StateKind::Join))
            .collect();
        let ranges = |items: &[TimelineItem], line| -> Vec<_> {
            find_update_runs(items, &TimelineFilter::SHOW_ALL, line)
                .into_iter()
                .map(|run| (run.range.start, run.range.end))
                .collect()
        };
        assert_eq!(ranges(&items, None), [(0, 6)]);
        assert_eq!(ranges(&items, Some(3)), [(0, 3), (3, 6)]);
        // The SDK's marker is not drawn, and ends nothing.
        items.insert(3, item("m", ItemKind::ReadMarker));
        assert_eq!(ranges(&items, None), [(0, 7)]);
    }

    #[test]
    fn hidden_events_neither_count_nor_end_a_run() {
        let hidden = |id: &str, kind| {
            let mut item = state(id, kind);
            if let ItemKind::Event(event) = &mut item.kind {
                event.category = diddy_core::EventCategory::Profile;
            }
            item
        };
        let filter = TimelineFilter {
            hide_profile: true,
            ..TimelineFilter::SHOW_ALL
        };
        let items = [
            hidden("0", StateKind::NameChange),
            state("1", StateKind::Join),
            hidden("2", StateKind::NameChange),
            state("3", StateKind::Join),
            state("4", StateKind::Invite),
            hidden("5", StateKind::NameChange),
        ];
        let runs = find_update_runs(&items, &filter, None);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].range, 1..5);
        assert_eq!(runs[0].key, "1");
        assert_eq!(summarize_updates(&runs[0].kinds), "2 joined · 1 invited");

        // Two shown updates are no run, whatever hides between them.
        assert!(find_update_runs(&items[..4], &filter, None).is_empty());
        // With everything shown the name changes count too.
        let all = find_update_runs(&items, &TimelineFilter::SHOW_ALL, None);
        assert_eq!(all[0].range, 0..6);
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
            sentence: StateSentence::Invited {
                actor: "Ava".into(),
                target: "Leo".into(),
            },
        };
        let (text, bold) = bold_ranges(&content);
        assert_eq!(text, "Ava invited Leo");
        assert_eq!(bold, vec![0..3, 12..15]);
    }

    #[test]
    fn created_by_reads_like_the_previous_client() {
        let time = jiff::civil::date(2026, 12, 9)
            .at(9, 43, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap();
        assert_eq!(
            created_by_line("ava", &time),
            "Created by @ava on 9 December 2026 9:43 AM"
        );
    }

    #[test]
    fn created_by_bolds_the_creator() {
        let time = jiff::civil::date(2026, 12, 9)
            .at(9, 43, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap();
        for creator in ["ava", "Zoë Müller"] {
            let line = created_by_line(creator, &time);
            assert_eq!(
                &line[created_by_name_range(&line, creator)],
                format!("@{creator}")
            );
        }
    }

    #[test]
    fn intro_avatar_is_round_only_for_direct_chats() {
        assert_eq!(intro_avatar_radius(true), None);
        assert_eq!(intro_avatar_radius(false), Some(intro::ROOM_RADIUS));
    }

    #[test]
    fn folded_and_hidden_updates_do_not_fill_a_window() {
        let everything = TimelineFilter::default();
        let mut items: Vec<_> = (0..40)
            .map(|n| state(&n.to_string(), StateKind::Join))
            .collect();
        let runs = find_update_runs(&items, &everything, None);
        assert_eq!(rows_up_to(&items, &everything, &runs, 25), 1);
        assert_eq!(rows_up_to(&items, &everything, &[], 25), 25);
        let message = EventContent::Message {
            style: diddy_core::MessageStyle::Text,
            body: "hi".into(),
            formatted_html: None,
            edited: false,
        };
        items.push(item("m", ItemKind::Event(event(message))));
        items.push(item("d", ItemKind::DateDivider { timestamp_ms: 0 }));
        let runs = find_update_runs(&items, &everything, None);
        assert_eq!(rows_up_to(&items, &everything, &runs, 25), 2);
        assert_eq!(rows_up_to(&items, &everything, &runs, 1), 1);
        assert_eq!(rows_up_to(&[], &everything, &[], 25), 0);
    }

    #[test]
    fn skeleton_rows_look_like_messages() {
        for n in 0..OPENING_ROWS {
            let row = skeleton_row(n);
            assert!(row.name < row.message[0], "{row:?}");
            assert!(row.message[1] < row.message[0], "{row:?}");
        }
        assert_ne!(skeleton_row(0), skeleton_row(1));
        // Both sides show, even in the few above the first message.
        assert!((0..SKELETON_ROWS).any(skeleton_is_own));
        assert!(!(0..SKELETON_ROWS).all(skeleton_is_own));
    }

    #[test]
    fn intro_texts() {
        assert_eq!(intro_title("dev", false), "Welcome to dev");
        assert_eq!(intro_title("Mia", true), "Mia");
        assert_eq!(
            intro_line("Mia", true),
            "This is where your conversation with Mia begins."
        );
        assert_eq!(old_room_label(true), "Open Old Room");
        assert_eq!(old_room_label(false), "Join Old Room");
    }

    #[test]
    fn only_the_last_row_has_room_below() {
        assert_eq!(row_bottom_padding(4, 5), TIMELINE_END_PADDING);
        assert_eq!(row_bottom_padding(0, 1), TIMELINE_END_PADDING);
        assert_eq!(row_bottom_padding(0, 5), 0.);
        assert_eq!(row_bottom_padding(3, 5), 0.);
        assert_eq!(row_bottom_padding(0, 0), 0.);
    }
}
