//! The room list as rows of a virtual list: only the rows in view are built,
//! so a long list costs no more to draw than a short one. Which rooms and
//! categories there are is decided in [`crate::rail`]. Going through them with
//! the keyboard is in here too, as are the rows to scroll to and what is
//! unread out of view.
//!
//! Kept free of GPUI so the order and the scroll anchoring can be tested.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use diddy_core::RoomSummary;

use crate::rail::Unread;

/// One row of the room list.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// The Inbox's pages.
    Inbox,
    /// How many invitations wait for an answer, above Home's rooms.
    Invites(usize),
    /// "No rooms here."
    Empty,
    /// A foldable category.
    Header(Header),
    /// A room, with the people in its call below it.
    Room { room: RoomSummary, active: bool },
    /// Home's left rooms, with their own header.
    LeftRooms,
}

/// What the "+" of a category header makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Add {
    Room,
    Chat,
}

/// A category header: `category` is what folding it toggles, `gap` sets it
/// 16 px apart from a category above it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub id: String,
    pub label: String,
    pub category: String,
    pub folded: bool,
    pub gap: bool,
    pub add: Option<Add>,
    /// What is unread in it while it is folded; [`rows`] counts it.
    pub unread: Unread,
}

impl Row {
    /// What identifies the row from one draw to the next, for the list to
    /// keep the heights it measured and the row the user scrolled to.
    pub fn key(&self) -> String {
        match self {
            Row::Inbox => "inbox".into(),
            Row::Invites(_) => "invites".into(),
            Row::Empty => "empty".into(),
            Row::Header(header) => format!("header:{}:{}:{}", header.id, header.folded, header.gap),
            Row::Room { room, .. } => format!("room:{}", room.id),
            Row::LeftRooms => "left-rooms".into(),
        }
    }
}

/// A category with its rooms, in list order.
pub struct Section {
    pub header: Header,
    pub rooms: Vec<RoomSummary>,
}

/// Everything the list shows, top to bottom.
#[derive(Default)]
pub struct Parts {
    pub inbox: bool,
    /// Home's pending invitations.
    pub invites: usize,
    /// Home's Favourites, then the Rooms header (its rooms are `entries`).
    pub favourites: Option<Section>,
    pub rooms_header: Option<Header>,
    pub empty: bool,
    /// The rooms and categories of [`crate::rail::room_list`].
    pub entries: Vec<Entry>,
    /// Home's favourite direct chats, right above its "Direct Messages".
    pub direct_favourites: Option<Section>,
    pub direct: Option<Section>,
    pub space_direct: Option<Section>,
    pub left_rooms: bool,
    /// The room shown as open.
    pub selected: Option<String>,
}

/// A row of [`crate::rail::room_list`], owned.
pub enum Entry {
    Header(Header),
    Room(RoomSummary),
}

/// The rows of `parts`, in order.
pub fn rows(parts: Parts) -> Vec<Row> {
    let selected = parts.selected;
    let room = |room: RoomSummary| {
        let active = selected.as_deref() == Some(room.id.as_str());
        Row::Room { room, active }
    };
    let mut rows = Vec::new();
    let section = |rows: &mut Vec<Row>, section: Option<Section>| {
        if let Some(section) = section {
            rows.push(Row::Header(section.header));
            rows.extend(section.rooms.into_iter().map(room));
        }
    };
    if parts.inbox {
        rows.push(Row::Inbox);
    }
    if parts.invites > 0 {
        rows.push(Row::Invites(parts.invites));
    }
    section(&mut rows, parts.favourites);
    rows.extend(parts.rooms_header.map(Row::Header));
    if parts.empty {
        rows.push(Row::Empty);
    }
    for entry in parts.entries {
        rows.push(match entry {
            Entry::Header(header) => Row::Header(header),
            Entry::Room(summary) => room(summary),
        });
    }
    section(&mut rows, parts.direct_favourites);
    section(&mut rows, parts.direct);
    section(&mut rows, parts.space_direct);
    if parts.left_rooms {
        rows.push(Row::LeftRooms);
    }
    count_folded(&mut rows);
    rows
}

/// The rows as a phone shows Home: all chats in one list, the latest first, without categories.
pub fn latest_first(rows: Vec<Row>) -> Vec<Row> {
    let (mut chats, mut rest): (Vec<Row>, Vec<Row>) = rows
        .into_iter()
        .filter(|row| !matches!(row, Row::Header(_)))
        .partition(|row| matches!(row, Row::Room { .. }));
    chats.sort_by_key(|row| match row {
        Row::Room { room, .. } => std::cmp::Reverse((
            room.latest.as_ref().map(|latest| latest.at_ms),
            room.recency,
        )),
        _ => std::cmp::Reverse((None, None)),
    });
    // The left rooms stay at the end, everything else at the top.
    let left = rest.iter().position(|row| *row == Row::LeftRooms);
    let left = left.map(|at| rest.remove(at));
    rest.extend(chats);
    rest.extend(left);
    rest
}

/// The rows of a phone's Activity tab: the invites, then every room with something in it that is
/// for the user, the latest first.
pub fn activity(rooms: &[RoomSummary], invites: usize) -> Vec<Row> {
    let invites = (invites > 0).then_some(Row::Invites(invites));
    let rooms = rooms
        .iter()
        .filter(|room| room.is_listed() && !crate::rail::Unread::of(room).is_empty())
        .map(|room| Row::Room {
            room: room.clone(),
            active: false,
        });
    latest_first(invites.into_iter().chain(rooms).collect())
}

/// Sums what is unread below each folded header. Its unread rooms are still
/// listed, so the rows up to the next header have them all.
fn count_folded(rows: &mut [Row]) {
    let mut below = Vec::new();
    for ix in (0..rows.len()).rev() {
        match &mut rows[ix] {
            Row::Room { room, .. } => below.push(Unread::of(room)),
            Row::Header(header) => {
                if header.folded {
                    header.unread = below.iter().copied().sum();
                }
                below.clear();
            }
            _ => below.clear(),
        }
    }
}

/// How often the room of the row at `ix` is listed above it: 1 for the second
/// row of a room that is in two categories.
pub fn listed_above(rows: &[Row], ix: usize) -> usize {
    let Some(Row::Room { room, .. }) = rows.get(ix) else {
        return 0;
    };
    rows[..ix]
        .iter()
        .filter(|row| matches!(row, Row::Room { room: above, .. } if above.id == room.id))
        .count()
}

/// Where a shortcut goes from the open room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
    NextUnread,
    PreviousUnread,
}

/// The row of the room `step` opens. The plain steps end at the ends of the
/// list; those to unread rooms go around, so that they find every one.
///
/// A room that is in two categories is listed twice. `cursor`, the row the
/// keyboard is on, says from which of its rows to go on.
pub fn step_room(
    rows: &[Row],
    selected: Option<&str>,
    cursor: Option<usize>,
    step: Step,
) -> Option<usize> {
    let mut rooms: Vec<(usize, &RoomSummary)> = rows
        .iter()
        .enumerate()
        .filter_map(|(ix, row)| match row {
            Row::Room { room, .. } => Some((ix, room)),
            _ => None,
        })
        .collect();
    if matches!(step, Step::Previous | Step::PreviousUnread) {
        rooms.reverse();
    }
    let is_open = |room: &RoomSummary| selected == Some(room.id.as_str());
    let at = rooms
        .iter()
        .position(|(ix, room)| cursor == Some(*ix) && is_open(room))
        .or_else(|| rooms.iter().position(|(_, room)| is_open(room)));
    let (before, after) = match at {
        Some(at) => (&rooms[..at], &rooms[at + 1..]),
        None => (&rooms[..0], &rooms[..]),
    };
    let mut others = after.iter().filter(|(_, room)| !is_open(room));
    let found = match step {
        Step::Next | Step::Previous => others.next(),
        Step::NextUnread | Step::PreviousUnread => others
            .chain(before.iter().filter(|(_, room)| !is_open(room)))
            .find(|(_, room)| !Unread::of(room).is_empty()),
    };
    found.map(|(ix, _)| *ix)
}

/// What a key does while the list has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKey {
    Down,
    Up,
    First,
    Last,
    /// Opens the room or folds the category.
    Press,
    /// Folds (`true`) or unfolds the category.
    Fold(bool),
    Menu,
}

/// `key` as GPUI names it; `shift` and `other` say which modifiers are held.
pub fn list_key(key: &str, shift: bool, other: bool) -> Option<ListKey> {
    if other {
        return None;
    }
    if shift {
        return (key == "f10").then_some(ListKey::Menu);
    }
    Some(match key {
        "down" => ListKey::Down,
        "up" => ListKey::Up,
        "home" => ListKey::First,
        "end" => ListKey::Last,
        "enter" | "space" => ListKey::Press,
        "left" => ListKey::Fold(true),
        "right" => ListKey::Fold(false),
        "menu" => ListKey::Menu,
        _ => return None,
    })
}

/// Whether the keyboard stops at `row`.
fn is_stop(row: &Row) -> bool {
    matches!(row, Row::Invites(_) | Row::Header(_) | Row::Room { .. })
}

/// Where the row the keyboard was on is in the new list: a category stays the
/// same one when it is folded.
pub fn keep_stop(old: &[Row], new: &[Row], current: usize) -> Option<usize> {
    let same = |row: &Row| match (old.get(current), row) {
        (Some(Row::Room { room: old, .. }), Row::Room { room, .. }) => old.id == room.id,
        (Some(Row::Header(old)), Row::Header(header)) => old.id == header.id,
        (Some(Row::Invites(_)), Row::Invites(_)) => true,
        _ => false,
    };
    same_place(old, new, current, same)
}

/// Where the row at `at` of `old` is in `new`, by the rows that are the `same`
/// as it. A room in two categories has two of them: the second one stays the
/// second one, as long as there are two.
fn same_place<T>(old: &[T], new: &[T], at: usize, same: impl Fn(&T) -> bool) -> Option<usize> {
    let above = old.iter().take(at).filter(|row| same(row)).count();
    let mut places = (0..new.len()).filter(|ix| same(&new[*ix]));
    let first = places.next()?;
    Some(places.take(above).last().unwrap_or(first))
}

/// The row the keyboard is on when it comes to the list: the open room, or
/// the first row there is.
pub fn first_stop(rows: &[Row]) -> Option<usize> {
    rows.iter()
        .position(|row| matches!(row, Row::Room { active: true, .. }))
        .or_else(|| rows.iter().position(is_stop))
}

/// Where `key` moves the keyboard from `current`; it stays at the ends.
pub fn move_stop(rows: &[Row], current: usize, key: ListKey) -> Option<usize> {
    let stop = |ix: &usize| rows.get(*ix).is_some_and(is_stop);
    match key {
        ListKey::Down => (current + 1..rows.len()).find(stop),
        ListKey::Up => (0..current.min(rows.len())).rev().find(stop),
        ListKey::First => (0..rows.len()).find(stop),
        ListKey::Last => (0..rows.len()).rev().find(stop),
        ListKey::Press | ListKey::Fold(_) | ListKey::Menu => None,
    }
}

/// What the view of the list holds on to when the rows change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// It is at the start of the list and stays there, whatever arrives.
    Start,
    /// This row of the new list comes to the top, as far into it as before.
    Row(usize),
    /// Nothing that was in view is left: the list keeps its pixel offset.
    Pixels,
}

/// Where the view goes, which had the row `top` of `old` at its top, or was
/// at the start of the list. Rows that come or go above it do not move what
/// the user looks at. A row that leaves its place, as a chat does that gets a
/// message, does not take the view along: the first row from the top that
/// kept its order among the others holds it.
pub fn hold(old: &[String], new: &[String], top: usize, at_start: bool) -> Hold {
    if at_start {
        return Hold::Start;
    }
    // A room in two categories has two rows: the second one stays the second
    // one, as long as there are two.
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (ix, key) in new.iter().enumerate() {
        places.entry(same_row(key)).or_default().push(ix);
    }
    let mut above: HashMap<&str, usize> = HashMap::new();
    let now: Vec<Option<usize>> = old
        .iter()
        .map(|key| {
            let key = same_row(key);
            let places = places.get(key)?;
            let above = above.entry(key).or_default();
            let place = places.get(*above).or(places.last()).copied();
            *above += 1;
            place
        })
        .collect();
    let kept = kept_order(&now);
    let held =
        (top..old.len()).find_map(|at| now[at].filter(|_| kept[at]).map(|place| (at, place)));
    match held {
        Some((at, place)) => Hold::Row(place.saturating_sub(at - top)),
        None => Hold::Pixels,
    }
}

/// The part of a row's key that says which row it is: a category stays the
/// same one when it is folded.
fn same_row(key: &str) -> &str {
    if key.starts_with("header:") {
        // Without whether it is folded and set apart.
        key.rsplitn(3, ':').nth(2).unwrap_or(key)
    } else {
        key
    }
}

/// Which rows kept their order: the longest run of `places`, not necessarily
/// next to each other, that only goes up. `None` is a row that is gone.
fn kept_order(places: &[Option<usize>]) -> Vec<bool> {
    // `ends[n]` is the place and row that end the run of `n + 1` rows found so
    // far whose last place is the lowest.
    let mut ends: Vec<(usize, usize)> = Vec::new();
    let mut before = vec![None; places.len()];
    for (row, place) in places.iter().enumerate() {
        let Some(place) = *place else {
            continue;
        };
        let length = ends.partition_point(|&(end, _)| end < place);
        before[row] = length.checked_sub(1).map(|ix| ends[ix].1);
        match ends.get_mut(length) {
            Some(end) => *end = (place, row),
            None => ends.push((place, row)),
        }
    }
    let mut kept = vec![false; places.len()];
    let mut next = ends.last().map(|&(_, row)| row);
    while let Some(row) = next {
        kept[row] = true;
        next = before[row];
    }
    kept
}

/// The row to scroll to the top of the view so that `ix` shows, with a few
/// of the rows above it.
pub fn reveal_top(ix: usize) -> usize {
    ix.saturating_sub(3)
}

/// The row that should become the list's top row instead of `top`, which is
/// above the `visible` ones. None while the list `glides` to its start: that
/// goes by pixels from row 0 and ends if the list is put elsewhere.
pub fn row_to_start_from(top: usize, visible: &Range<usize>, glides: bool) -> Option<usize> {
    (!glides && !visible.is_empty() && visible.start > top).then_some(visible.start)
}

/// The row to scroll to for the room that was `selected`: the one the
/// keyboard is on if it is a row of that room, else its first. `None` if the
/// room is not listed, or one of its rows is `visible` already.
pub fn row_to_reveal(
    rows: &[Row],
    mut visible: Range<usize>,
    selected: &str,
    cursor: Option<usize>,
) -> Option<usize> {
    let is_it =
        |ix: &usize| matches!(rows.get(*ix), Some(Row::Room { room, .. }) if room.id == selected);
    if visible.any(|ix| is_it(&ix)) {
        return None;
    }
    cursor.filter(is_it).or_else(|| (0..rows.len()).find(is_it))
}

/// The unread rooms on one side of the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hidden {
    /// The row of the one nearest to the view.
    pub row: usize,
    /// How many there are.
    pub rooms: usize,
    /// One of them has a mention.
    pub mention: bool,
}

/// The unread rooms above and below the view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutOfView {
    pub above: Option<Hidden>,
    pub below: Option<Hidden>,
}

/// What is unread outside the `visible` rows. A room counts once: not at all
/// if one of its rows is visible or it is the open one, and above if it has
/// rows on both sides.
pub fn unread_out_of_view(rows: &[Row], visible: Range<usize>) -> OutOfView {
    let unread: Vec<(usize, &RoomSummary)> = rows
        .iter()
        .enumerate()
        .filter_map(|(ix, row)| match row {
            Row::Room {
                room,
                active: false,
            } if !Unread::of(room).is_empty() => Some((ix, room)),
            _ => None,
        })
        .collect();
    let mut counted: HashSet<&str> = unread
        .iter()
        .filter(|(ix, _)| visible.contains(ix))
        .map(|(_, room)| room.id.as_str())
        .collect();
    let mut found = OutOfView::default();
    // From the view outwards, so that the first one is the nearest.
    let above = unread.iter().rev().filter(|(ix, _)| *ix < visible.start);
    let below = unread.iter().filter(|(ix, _)| *ix >= visible.end);
    for (ix, room) in above {
        count_hidden(&mut found.above, *ix, room, &mut counted);
    }
    for (ix, room) in below {
        count_hidden(&mut found.below, *ix, room, &mut counted);
    }
    found
}

fn count_hidden<'a>(
    side: &mut Option<Hidden>,
    row: usize,
    room: &'a RoomSummary,
    counted: &mut HashSet<&'a str>,
) {
    if !counted.insert(room.id.as_str()) {
        return;
    }
    let hidden = side.get_or_insert(Hidden {
        row,
        rooms: 0,
        mention: false,
    });
    hidden.rooms += 1;
    hidden.mention |= room.unread_highlights > 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(id: &str) -> RoomSummary {
        RoomSummary {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        }
    }

    fn header(id: &str, gap: bool) -> Header {
        Header {
            id: id.into(),
            label: id.into(),
            category: id.into(),
            folded: false,
            gap,
            add: None,
            unread: Unread::default(),
        }
    }

    fn keys(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::key).collect()
    }

    #[test]
    fn a_phone_lists_the_chats_by_their_last_message() {
        let room = |id: &str, at_ms: Option<u64>| Row::Room {
            room: RoomSummary {
                latest: at_ms.map(|at_ms| {
                    Box::new(diddy_core::LatestMessage {
                        own: false,
                        sender_name: None,
                        at_ms,
                        text: diddy_core::PreviewText::Message,
                        failed: false,
                        trust: None,
                    })
                }),
                ..summary(id)
            },
            active: false,
        };
        let rows = latest_first(vec![
            Row::Invites(1),
            Row::Header(header("rooms", false)),
            room("!silent", None),
            room("!old", Some(1)),
            Row::Header(header("direct", true)),
            room("!new", Some(2)),
            Row::LeftRooms,
        ]);
        assert_eq!(
            keys(&rows),
            [
                "invites",
                "room:!new",
                "room:!old",
                "room:!silent",
                "left-rooms"
            ]
        );
    }

    #[test]
    fn home_rows_come_in_the_sidebar_order() {
        let rows = rows(Parts {
            invites: 2,
            favourites: Some(Section {
                header: header("home-favourites", false),
                rooms: vec![summary("!fav")],
            }),
            rooms_header: Some(header("home-rooms", false)),
            entries: vec![Entry::Room(summary("!a")), Entry::Room(summary("!b"))],
            direct_favourites: Some(Section {
                header: header("home-direct-favourites", true),
                rooms: vec![summary("!fav-dm")],
            }),
            direct: Some(Section {
                header: header("home-direct", true),
                rooms: vec![summary("!dm")],
            }),
            left_rooms: true,
            selected: Some("!b".into()),
            ..Default::default()
        });
        assert_eq!(
            keys(&rows),
            [
                "invites",
                "header:home-favourites:false:false",
                "room:!fav",
                "header:home-rooms:false:false",
                "room:!a",
                "room:!b",
                "header:home-direct-favourites:false:true",
                "room:!fav-dm",
                "header:home-direct:false:true",
                "room:!dm",
                "left-rooms",
            ]
        );
        let active: Vec<bool> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Room { active, .. } => Some(*active),
                _ => None,
            })
            .collect();
        assert_eq!(active, [false, false, true, false, false]);
    }

    #[test]
    fn space_rows_put_the_direct_chats_last() {
        let rows = rows(Parts {
            entries: vec![
                Entry::Room(summary("!a")),
                Entry::Header(header("space-sub", true)),
                Entry::Room(summary("!c")),
            ],
            space_direct: Some(Section {
                header: header("space-direct", true),
                rooms: vec![summary("!dm")],
            }),
            ..Default::default()
        });
        assert_eq!(
            keys(&rows),
            [
                "room:!a",
                "header:space-sub:false:true",
                "room:!c",
                "header:space-direct:false:true",
                "room:!dm",
            ]
        );
    }

    #[test]
    fn an_empty_list_says_so() {
        let rows = rows(Parts {
            empty: true,
            ..Default::default()
        });
        assert_eq!(keys(&rows), ["empty"]);
        let inbox = super::rows(Parts {
            inbox: true,
            ..Default::default()
        });
        assert_eq!(keys(&inbox), ["inbox"]);
    }

    fn named(names: &str) -> Vec<String> {
        names.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_list_at_its_start_stays_there() {
        let old = named("room:a room:b room:c");
        // One arrives, one gets a message, an invite comes.
        for new in [
            "room:0 room:a room:b room:c",
            "room:c room:a room:b",
            "invites room:a room:b room:c",
        ] {
            assert_eq!(hold(&old, &named(new), 0, true), Hold::Start, "{new}");
        }
    }

    #[test]
    fn the_row_at_the_top_stays_in_view_when_rows_above_it_change() {
        let old = named("invites room:a room:b room:c");
        // A room above it left.
        let new = named("invites room:b room:c");
        assert_eq!(hold(&old, &new, 2, false), Hold::Row(1));
        // One arrived above it.
        let new = named("invites room:0 room:a room:b room:c");
        assert_eq!(hold(&old, &new, 2, false), Hold::Row(3));
        // Nothing from the top of the view on is left, or the list was empty.
        assert_eq!(hold(&old, &new[..2], 2, false), Hold::Pixels);
        assert_eq!(hold(&[], &new, 0, false), Hold::Pixels);
    }

    #[test]
    fn a_row_that_leaves_for_the_top_does_not_take_the_view_along() {
        let old = named("room:a room:b room:c room:d room:e room:f");
        // The one at the top of the view gets a message: the others stay.
        let new = named("room:d room:a room:b room:c room:e room:f");
        assert_eq!(hold(&old, &new, 3, false), Hold::Row(3));
        // So do they with two rows on the move.
        let new = named("room:d room:e room:a room:b room:c room:f");
        assert_eq!(hold(&old, &new, 3, false), Hold::Row(3));
        // One from further down arrives above the view.
        let new = named("room:f room:a room:b room:c room:d room:e");
        assert_eq!(hold(&old, &new, 2, false), Hold::Row(3));
    }

    #[test]
    fn the_rows_below_a_removed_one_stay_in_place() {
        let old = named("room:a room:b room:c room:d room:e");
        let new = named("room:a room:c room:d room:e");
        assert_eq!(hold(&old, &new, 1, false), Hold::Row(0));
    }

    #[test]
    fn folding_a_category_moves_nothing_above_it() {
        let open = named(
            "room:a header:x:false:true room:b header:y:false:true room:c room:d room:e room:f",
        );
        let folded =
            named("room:a header:x:true:true header:y:false:true room:c room:d room:e room:f");
        // With a row or the header itself at the top of the view.
        for top in [0, 1] {
            assert_eq!(hold(&open, &folded, top, false), Hold::Row(top));
            assert_eq!(hold(&folded, &open, top, false), Hold::Row(top));
        }
    }

    fn unread(id: &str, notifications: u64, highlights: u64) -> RoomSummary {
        RoomSummary {
            unread_notifications: notifications,
            unread_highlights: highlights,
            ..summary(id)
        }
    }

    #[test]
    fn a_folded_header_counts_what_is_unread_below_it() {
        let folded = |id| Header {
            folded: true,
            ..header(id, false)
        };
        let rows = rows(Parts {
            entries: vec![
                Entry::Header(folded("a")),
                Entry::Room(unread("!1", 2, 0)),
                Entry::Room(unread("!2", 3, 1)),
                Entry::Header(header("b", true)),
                Entry::Room(unread("!3", 5, 0)),
                Entry::Header(folded("c")),
            ],
            ..Default::default()
        });
        let counts: Vec<_> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Header(header) => {
                    Some((header.unread.notifications, header.unread.highlights))
                }
                _ => None,
            })
            .collect();
        // An open one shows its rooms' own badges.
        assert_eq!(counts, [(5, 1), (0, 0), (0, 0)]);
    }

    fn listed() -> Vec<Row> {
        rows(Parts {
            rooms_header: Some(header("rooms", false)),
            entries: ["!a", "!b", "!c", "!d"]
                .map(|id| {
                    let new = u64::from(id == "!a" || id == "!d");
                    Entry::Room(unread(id, new, 0))
                })
                .into(),
            left_rooms: true,
            selected: Some("!c".into()),
            ..Default::default()
        })
    }

    /// The room `step` opens.
    fn step_from<'a>(
        rows: &'a [Row],
        selected: Option<&str>,
        cursor: Option<usize>,
        step: Step,
    ) -> Option<&'a str> {
        match &rows[step_room(rows, selected, cursor, step)?] {
            Row::Room { room, .. } => Some(&room.id),
            _ => None,
        }
    }

    #[test]
    fn the_shortcuts_go_through_the_listed_rooms() {
        let rows = listed();
        let step = |from: &str, step| step_from(&rows, Some(from), None, step);
        assert_eq!(step("!b", Step::Next), Some("!c"));
        assert_eq!(step("!b", Step::Previous), Some("!a"));
        assert_eq!(step("!d", Step::Next), None);
        assert_eq!(step("!a", Step::Previous), None);
        // Unread ones are found on the other side of the list too.
        assert_eq!(step("!b", Step::NextUnread), Some("!d"));
        assert_eq!(step("!d", Step::NextUnread), Some("!a"));
        assert_eq!(step("!b", Step::PreviousUnread), Some("!a"));
        assert_eq!(step("!a", Step::PreviousUnread), Some("!d"));
        // From a page or a room that is not listed: the ends.
        assert_eq!(step_from(&rows, None, None, Step::Next), Some("!a"));
        assert_eq!(step("!gone", Step::Previous), Some("!d"));
        assert_eq!(step_room(&[], None, None, Step::Next), None);
    }

    #[test]
    fn the_open_room_is_not_the_next_unread_one() {
        let rows = rows(Parts {
            entries: vec![Entry::Room(unread("!a", 1, 0)), Entry::Room(summary("!b"))],
            ..Default::default()
        });
        assert_eq!(step_room(&rows, Some("!a"), None, Step::NextUnread), None);
    }

    /// `!a` is in both categories.
    fn listed_twice() -> Vec<Row> {
        rows(Parts {
            entries: vec![
                Entry::Header(header("one", false)),
                Entry::Room(unread("!a", 1, 0)),
                Entry::Room(summary("!b")),
                Entry::Header(header("two", true)),
                Entry::Room(unread("!a", 1, 0)),
                Entry::Room(summary("!c")),
            ],
            ..Default::default()
        })
    }

    #[test]
    fn the_shortcuts_get_past_a_room_that_is_listed_twice() {
        let rows = listed_twice();
        let step = |open: &str, at, step| step_room(&rows, Some(open), Some(at), step);
        assert_eq!(step("!a", 1, Step::Next), Some(2));
        assert_eq!(step("!b", 2, Step::Next), Some(4));
        assert_eq!(step("!a", 4, Step::Next), Some(5));
        assert_eq!(step("!c", 5, Step::Previous), Some(4));
        assert_eq!(step("!a", 4, Step::Previous), Some(2));
        // The keyboard is on another row than the open room.
        assert_eq!(step("!a", 5, Step::Next), Some(2));
        // The other row of the open room is not another unread room.
        assert_eq!(step("!a", 1, Step::NextUnread), None);
        assert_eq!(step("!a", 4, Step::NextUnread), None);
    }

    #[test]
    fn two_rows_of_a_room_can_be_told_apart() {
        let rows = listed_twice();
        let above: Vec<usize> = (0..rows.len()).map(|ix| listed_above(&rows, ix)).collect();
        assert_eq!(above, [0, 0, 0, 0, 1, 0]);
        assert_eq!(listed_above(&rows, 9), 0);
    }

    #[test]
    fn a_room_that_is_listed_twice_keeps_its_place() {
        let old = listed_twice();
        let mut new = old.clone();
        new.insert(0, Row::Invites(1));
        assert_eq!(keep_stop(&old, &new, 1), Some(2));
        assert_eq!(keep_stop(&old, &new, 4), Some(5));
        let held = |new: &[Row], top| hold(&keys(&old), &keys(new), top, false);
        assert_eq!(held(&new, 1), Hold::Row(2));
        assert_eq!(held(&new, 4), Hold::Row(5));
        // Only one is left.
        assert_eq!(keep_stop(&old, &old[..4], 4), Some(1));
        assert_eq!(held(&old[..4], 3), Hold::Row(3));
        assert_eq!(held(&old[..4], 4), Hold::Pixels);
    }

    #[test]
    fn the_keyboard_starts_at_the_open_room_and_skips_what_is_no_row() {
        let rows = listed();
        // rooms header, !a, !b, !c, !d, left rooms
        assert_eq!(first_stop(&rows), Some(3));
        assert_eq!(first_stop(&rows[..2]), Some(0));
        assert_eq!(first_stop(&[Row::Empty]), None);
        assert_eq!(move_stop(&rows, 3, ListKey::Down), Some(4));
        assert_eq!(move_stop(&rows, 4, ListKey::Down), None);
        assert_eq!(move_stop(&rows, 1, ListKey::Up), Some(0));
        assert_eq!(move_stop(&rows, 0, ListKey::Up), None);
        assert_eq!(move_stop(&rows, 2, ListKey::Last), Some(4));
        assert_eq!(move_stop(&rows, 2, ListKey::First), Some(0));
        assert_eq!(move_stop(&rows, 2, ListKey::Press), None);
        // The list got shorter meanwhile.
        assert_eq!(move_stop(&rows, 40, ListKey::Down), None);
    }

    #[test]
    fn the_keyboard_stays_on_a_category_it_folds() {
        let old = listed();
        let folded = Header {
            folded: true,
            ..header("rooms", false)
        };
        let new = vec![
            Row::Invites(1),
            Row::Header(folded),
            Row::Room {
                room: summary("!d"),
                active: false,
            },
        ];
        assert_eq!(keep_stop(&old, &new, 0), Some(1));
        assert_eq!(keep_stop(&old, &new, 4), Some(2));
        assert_eq!(keep_stop(&old, &new, 2), None);
        assert_eq!(keep_stop(&[], &new, 0), None);
    }

    #[test]
    fn a_room_that_was_selected_is_scrolled_to_unless_it_shows() {
        let rows = listed_twice();
        // header, !a, !b, header, !a, !c
        assert_eq!(row_to_reveal(&rows, 0..1, "!c", None), Some(5));
        assert_eq!(row_to_reveal(&rows, 0..6, "!c", None), None);
        assert_eq!(row_to_reveal(&rows, 0..1, "!gone", None), None);
        // Listed twice: the row the keyboard is on, else the first.
        assert_eq!(row_to_reveal(&rows, 0..1, "!a", None), Some(1));
        assert_eq!(row_to_reveal(&rows, 0..1, "!a", Some(4)), Some(4));
        assert_eq!(row_to_reveal(&rows, 0..1, "!a", Some(5)), Some(1));
        // Its second row was clicked: the first one stays out of view.
        assert_eq!(row_to_reveal(&rows, 3..6, "!a", None), None);
    }

    #[test]
    fn a_list_far_below_its_top_row_starts_from_the_first_row_in_view() {
        // Another space opened while scrolled: row 0 and all those pixels.
        assert_eq!(row_to_start_from(0, &(120..140), false), Some(120));
        // Scrolled by the wheel: the top row is in view.
        assert_eq!(row_to_start_from(120, &(120..140), false), None);
        // The way to the start goes by pixels from row 0.
        assert_eq!(row_to_start_from(0, &(20..40), true), None);
        // No row shows, so there is none to start from.
        assert_eq!(row_to_start_from(0, &(9..9), false), None);
    }

    #[test]
    fn the_view_starts_a_few_rows_above_the_one_scrolled_to() {
        assert_eq!(reveal_top(0), 0);
        assert_eq!(reveal_top(2), 0);
        assert_eq!(reveal_top(10), 7);
    }

    fn hidden(row: usize, rooms: usize, mention: bool) -> Option<Hidden> {
        Some(Hidden {
            row,
            rooms,
            mention,
        })
    }

    #[test]
    fn unread_rooms_outside_the_view_are_counted_on_their_side() {
        let rows = rows(Parts {
            entries: [
                unread("!above-far", 1, 1),
                unread("!above", 1, 0),
                summary("!read"),
                unread("!seen", 1, 0),
                unread("!below", 4, 0),
                unread("!below-far", 1, 0),
            ]
            .map(Entry::Room)
            .into(),
            ..Default::default()
        });
        assert_eq!(
            unread_out_of_view(&rows, 2..4),
            OutOfView {
                above: hidden(1, 2, true),
                below: hidden(4, 2, false),
            }
        );
        assert_eq!(unread_out_of_view(&rows, 0..6), OutOfView::default());
        // Nothing shows: every row is on one side of the view.
        assert_eq!(
            unread_out_of_view(&rows, 3..3),
            OutOfView {
                above: hidden(1, 2, true),
                below: hidden(3, 3, false),
            }
        );
    }

    #[test]
    fn a_muted_room_is_out_of_view_only_with_a_mention() {
        let muted = |id: &str, highlights| RoomSummary {
            notification_level: diddy_core::NotificationLevel::Mute,
            ..unread(id, 3, highlights)
        };
        let rows = |room| {
            rows(Parts {
                entries: vec![Entry::Room(summary("!a")), Entry::Room(room)],
                ..Default::default()
            })
        };
        assert_eq!(
            unread_out_of_view(&rows(muted("!m", 0)), 0..1),
            OutOfView::default()
        );
        assert_eq!(
            unread_out_of_view(&rows(muted("!m", 1)), 0..1).below,
            hidden(1, 1, true)
        );
    }

    #[test]
    fn the_open_room_is_not_out_of_view() {
        let rows = rows(Parts {
            entries: vec![Entry::Room(summary("!a")), Entry::Room(unread("!b", 1, 0))],
            selected: Some("!b".into()),
            ..Default::default()
        });
        assert_eq!(unread_out_of_view(&rows, 0..1), OutOfView::default());
    }

    #[test]
    fn a_room_listed_twice_is_counted_once() {
        let rows = listed_twice();
        // One of its rows shows.
        assert_eq!(unread_out_of_view(&rows, 4..6), OutOfView::default());
        assert_eq!(unread_out_of_view(&rows, 0..2), OutOfView::default());
        // A row on each side.
        assert_eq!(
            unread_out_of_view(&rows, 2..4),
            OutOfView {
                above: hidden(1, 1, false),
                below: None,
            }
        );
    }

    #[test]
    fn keys_with_modifiers_are_other_shortcuts() {
        assert_eq!(list_key("down", false, false), Some(ListKey::Down));
        assert_eq!(list_key("left", false, false), Some(ListKey::Fold(true)));
        assert_eq!(list_key("f10", true, false), Some(ListKey::Menu));
        assert_eq!(list_key("f10", false, false), None);
        assert_eq!(list_key("down", true, false), None);
        assert_eq!(list_key("down", false, true), None);
        assert_eq!(list_key("a", false, false), None);
    }
}
