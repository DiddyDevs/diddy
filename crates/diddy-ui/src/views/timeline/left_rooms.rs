//! The rooms that were open last, as they were shown, and the messages read ahead
//! of those likely opened next: opening one shows its messages in the same frame,
//! while the core opens the room and brings what is new.

use std::collections::{HashMap, VecDeque};

use diddy_core::{
    ItemKind, RoomIntroInfo, RoomMessages, RoomPermissions, RoomSenders, TimelineItem,
};
use gpui::{Context, ListOffset};

use super::TimelineView;
use crate::views::message_body::Bodies;
use crate::warm_rooms_model::WARM_ROOMS;

/// Rooms kept: those that are read ahead, and some more that were open.
const MAX_LEFT_ROOMS: usize = WARM_ROOMS + 4;

/// The messages kept of a room: some screens of its newest ones. It opens at
/// the bottom, and the core has the rest a moment later.
const KEPT_ROWS: usize = 80;
/// The most items kept to find that many: updates that the settings hide take
/// no space on the screen.
const MAX_KEPT_ITEMS: usize = 400;

/// What the timeline shows of a room.
pub(super) struct LeftRoom {
    pub items: Vec<TimelineItem>,
    pub rich: Bodies,
    pub senders: RoomSenders,
    pub permissions: RoomPermissions,
    pub pinned: Vec<String>,
    pub intro: Option<RoomIntroInfo>,
    pub hide_after: Option<u64>,
}

impl From<RoomMessages> for LeftRoom {
    fn from(room: RoomMessages) -> Self {
        Self {
            items: room.messages,
            rich: Bodies::default(),
            senders: RoomSenders::default(),
            permissions: RoomPermissions::default(),
            pinned: Vec::new(),
            intro: None,
            hide_after: room.hide_after,
        }
    }
}

/// The rooms left last, by room id, the latest at the back. All of them belong
/// to one account: the same room looks different to another one.
pub(super) struct LeftRooms<T = LeftRoom> {
    account: Option<String>,
    rooms: VecDeque<(String, T)>,
}

impl<T> Default for LeftRooms<T> {
    fn default() -> Self {
        Self {
            account: None,
            rooms: VecDeque::new(),
        }
    }
}

impl<T> LeftRooms<T> {
    /// Forgets the rooms unless they are `account`'s (`None`: signed out).
    pub fn belong_to(&mut self, account: Option<&str>) {
        if !self.are_of(account) {
            self.rooms.clear();
            self.account = account.map(str::to_owned);
        }
    }

    pub fn are_of(&self, account: Option<&str>) -> bool {
        self.account.as_deref() == account
    }

    pub fn keep(&mut self, room_id: String, room: T) {
        self.rooms.retain(|(id, _)| *id != room_id);
        self.rooms.push_back((room_id, room));
        while self.rooms.len() > MAX_LEFT_ROOMS {
            self.rooms.pop_front();
        }
    }

    /// Keeps what was read ahead of a room. It only takes the place of the same
    /// room or of the one left the longest.
    pub fn offer(&mut self, room_id: String, room: T) {
        if let Some((_, kept)) = self.rooms.iter_mut().find(|(id, _)| *id == room_id) {
            *kept = room;
            return;
        }
        if self.rooms.len() >= MAX_LEFT_ROOMS {
            self.rooms.pop_front();
        }
        self.rooms.push_back((room_id, room));
    }

    pub fn all(&self) -> impl Iterator<Item = &T> {
        self.rooms.iter().map(|(_, room)| room)
    }

    pub fn get(&self, room_id: &str) -> Option<&T> {
        let (_, room) = self.rooms.iter().find(|(id, _)| id == room_id)?;
        Some(room)
    }

    pub fn take(&mut self, room_id: &str) -> Option<T> {
        let ix = self.rooms.iter().position(|(id, _)| id == room_id)?;
        self.rooms.remove(ix).map(|(_, room)| room)
    }
}

/// The first of the items to keep, `shown` telling which take up space.
fn first_kept(len: usize, shown: impl Fn(usize) -> bool) -> usize {
    let mut rows = 0;
    let earliest = len.saturating_sub(MAX_KEPT_ITEMS);
    for ix in (earliest..len).rev() {
        rows += usize::from(shown(ix));
        if rows == KEPT_ROWS {
            return ix;
        }
    }
    earliest
}

fn event_id(item: &TimelineItem) -> Option<&str> {
    match &item.kind {
        ItemKind::Event(event) => event.event_id.as_deref(),
        _ => None,
    }
}

fn has_event(items: &[TimelineItem], event: &str) -> bool {
    items.iter().any(|item| event_id(item) == Some(event))
}

/// The rows that two lists of the same room have in common: `len` of them, from `old` on in the one
/// and from `new` on in the other.
#[derive(Debug, PartialEq, Eq)]
struct Common {
    old: usize,
    new: usize,
    len: usize,
}

/// Lays `new` over `old` where the last message of `old` that is still there says. What is the same
/// message in both is in the same place then, unless one was put in between.
fn common(old: &[TimelineItem], new: &[TimelineItem]) -> Option<Common> {
    let places: HashMap<&str, usize> = new
        .iter()
        .enumerate()
        .filter_map(|(ix, item)| Some((event_id(item)?, ix)))
        .collect();
    let (old_ix, new_ix) = (old.iter().enumerate().rev())
        .find_map(|(ix, item)| Some((ix, *places.get(event_id(item)?)?)))?;
    let before = old_ix.min(new_ix);
    let after = (old.len() - old_ix).min(new.len() - new_ix);
    Some(Common {
        old: old_ix - before,
        new: new_ix - before,
        len: before + after,
    })
}

/// The rows to measure again if only the `same` ones are as before. How high a row is also depends
/// on the ones next to it, and what is next to the first and the last one may be new.
fn changed_rows(same: &[bool]) -> impl Iterator<Item = usize> {
    let is_same = |ix: Option<usize>| ix.and_then(|ix| same.get(ix)).copied().unwrap_or(false);
    (0..same.len()).filter(move |&ix| {
        !(is_same(ix.checked_sub(1)) && is_same(Some(ix)) && is_same(Some(ix + 1)))
    })
}

/// Where the row `row` of `old` is in `new`. Item ids do not tell: a timeline that is built again
/// counts them from the start. Messages are found by their event, and a row without one (a date,
/// an unsent message) by its distance to the next message.
fn row_in(new: &[TimelineItem], old: &[TimelineItem], row: usize) -> Option<usize> {
    old.get(row..)?
        .iter()
        .enumerate()
        .find_map(|(after, item)| {
            let event = event_id(item)?;
            let found = new.iter().position(|item| event_id(item) == Some(event))?;
            Some(found.saturating_sub(after))
        })
}

impl TimelineView {
    /// For the log, see [`crate::memory_report`].
    pub(super) fn message_counts(&self) -> crate::memory_report::Messages {
        let left = || self.left_rooms.all();
        crate::memory_report::Messages {
            left_rooms: left().count(),
            left_messages: left().map(|room| room.items.len()).sum(),
            texts: self.rich.len() + left().map(|room| room.rich.len()).sum::<usize>(),
        }
    }

    /// Keeps what is shown of the open room, which is about to be left. Only
    /// the live timeline: one opened at an event is no place to come back to.
    pub(super) fn keep_left_room(&mut self, room_id: String) {
        if !(self.load.is_open() || self.load.is_kept()) || self.load.is_around() {
            return;
        }
        let first = first_kept(self.items.len(), |ix| {
            crate::timeline_model::is_shown(&self.items, ix, &self.filter)
        });
        // Copied, so that the space of a long history is not kept with it.
        let items = self.items.split_off(first);
        let mut rich = std::mem::take(&mut self.rich);
        rich.leave(&items.iter().map(|item| item.id.as_str()).collect());
        self.left_rooms.keep(
            room_id,
            LeftRoom {
                items,
                rich,
                senders: std::mem::take(&mut self.senders),
                permissions: self.permissions,
                pinned: std::mem::take(&mut self.pinned),
                intro: self.intro.take(),
                hide_after: self.hide_after,
            },
        );
    }

    /// Whether `room_id` can be shown at `event` as it was left.
    pub(super) fn left_room_has(&self, room_id: &str, event: &str) -> bool {
        let room = self.left_rooms.get(room_id);
        room.is_some_and(|room| has_event(&room.items, event))
    }

    /// Shows `room_id` as it was left, if it is one of the last ones, until
    /// the core answers. Returns whether it is. The caller has cleared the room before.
    pub(super) fn show_left_room(&mut self, room_id: &str) -> bool {
        let Some(room) = self.left_rooms.take(room_id) else {
            return false;
        };
        self.items = room.items;
        self.event_rcs = vec![None; self.items.len()];
        self.index.rebuild(&self.items);
        self.invalidate_readers();
        self.rich = room.rich;
        self.senders = room.senders;
        self.permissions = room.permissions;
        self.pinned = room.pinned;
        self.intro = room.intro;
        self.hide_after = room.hide_after;
        self.list.reset(self.items.len());
        self.refresh_runs();
        true
    }

    /// Replaces what was kept with the core's `items`. The message the room was
    /// opened at stays on screen, however many came after it. If the reader has
    /// scrolled up meanwhile, the row at the top of the view stays there.
    pub(super) fn take_over(&mut self, items: &[TimelineItem], cx: &mut Context<Self>) {
        let target = self.jump_target.take();
        if let Some(target) = &target
            && !has_event(items, target)
        {
            // So much is new that the core starts after it. What was kept shows
            // until the messages around it are there.
            self.load_around(target.clone(), cx);
            return;
        }
        self.load.snapshot();
        if self.items == items {
            return;
        }
        let top = self.list.logical_scroll_top();
        let anchor = (!self.at_bottom)
            .then(|| row_in(items, &self.items, top.item_ix))
            .flatten();
        let old = std::mem::replace(&mut self.items, items.to_vec());
        self.hover.clear();
        self.event_rcs = vec![None; self.items.len()];
        self.index.rebuild(&self.items);
        self.invalidate_readers();
        self.replace_rows(&old);
        if let Some(target) = target {
            self.at_bottom = false;
            self.scroll_to_event(&target, cx);
        } else if let Some(item_ix) = anchor {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            });
        }
        cx.notify();
    }

    /// The items have taken the place of `old`: measures and reads only what is new. Most of it is
    /// not, and all of it is on screen in the next frame.
    fn replace_rows(&mut self, old: &[TimelineItem]) {
        let Some(common) = common(old, &self.items) else {
            self.list.reset(self.items.len());
            return;
        };
        let end = common.new + common.len;
        self.list
            .splice(common.old + common.len..old.len(), self.items.len() - end);
        self.list.splice(0..common.old, common.new);
        let mut same = Vec::with_capacity(common.len);
        let mut renamed = Vec::new();
        for ix in 0..common.len {
            let (old, new) = (&old[common.old + ix], &self.items[common.new + ix]);
            same.push(old.kind == new.kind);
            if old.id != new.id {
                renamed.push((old.id.as_str(), new.id.as_str()));
            }
        }
        self.rich.rename(&renamed);
        for ix in changed_rows(&same) {
            self.list
                .remeasure_items(common.new + ix..common.new + ix + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::{EventContent, EventItem, MessageRelations, MessageStyle, SendState, UserRef};

    use super::*;

    /// Items as a timeline numbers them: from `first` on, whatever they are. "-" is a date.
    fn items(first: usize, events: &[&str]) -> Vec<TimelineItem> {
        let kind = |event: &str| match event {
            "-" => ItemKind::DateDivider { timestamp_ms: 0 },
            event => ItemKind::Event(EventItem {
                event_id: Some(event.into()),
                transaction_id: None,
                sender: UserRef {
                    id: "@a:x".into(),
                    name: "a".into(),
                    avatar_url: None,
                },
                timestamp_ms: 0,
                is_own: false,
                send_state: SendState::Sent,
                read_receipts: Vec::new(),
                content: EventContent::Message {
                    style: MessageStyle::Text,
                    body: event.into(),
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
                relations: MessageRelations::default(),
            }),
        };
        events
            .iter()
            .enumerate()
            .map(|(ix, event)| TimelineItem {
                id: (first + ix).to_string(),
                kind: kind(event),
            })
            .collect()
    }

    #[test]
    fn the_row_at_the_top_is_found_in_a_timeline_that_was_built_again() {
        let old = items(0, &["-", "$1", "$2", "-", "$3"]);
        // Older messages came along, so every item has another number and place.
        let new = items(0, &["$a", "$b", "-", "$1", "$2", "-", "$3", "$4"]);
        assert_eq!(row_in(&new, &old, 2), Some(4));
        assert_eq!(row_in(&new, &old, 3), Some(5), "the date above $3");
        // Fewer: what is gone is replaced by what comes next.
        let new = items(0, &["-", "$3", "$4"]);
        assert_eq!(row_in(&new, &old, 4), Some(1));
        assert_eq!(row_in(&new, &old, 1), Some(0));
        assert_eq!(row_in(&items(0, &["$9"]), &old, 1), None);
        assert_eq!(row_in(&new, &old, 9), None);
    }

    #[test]
    fn what_a_room_has_in_common_with_how_it_was_kept() {
        let old = items(0, &["-", "$1", "$2", "$3"]);
        let common = |new: &[&str]| common(&old, &items(50, new));
        let expected = |old, new, len| Some(Common { old, new, len });
        // Older and newer ones came along.
        let new = ["$a", "-", "$1", "$2", "$3", "$4"];
        assert_eq!(common(&new), expected(0, 1, 4));
        // The core has fewer.
        assert_eq!(common(&["$2", "$3", "$4", "$5"]), expected(2, 0, 2));
        // The last one was deleted for good.
        assert_eq!(common(&["$1", "$2"]), expected(1, 0, 2));
        assert_eq!(common(&["-", "$7"]), None);
        assert_eq!(common(&[]), None);
    }

    #[test]
    fn rows_are_measured_again_with_the_ones_around_a_change() {
        let changed = |same: &[bool]| changed_rows(same).collect::<Vec<_>>();
        assert_eq!(changed(&[true; 6]), [0, 5]);
        assert_eq!(
            changed(&[true, true, true, false, true, true, true]),
            [0, 2, 3, 4, 6]
        );
        assert!(changed(&[]).is_empty());
    }

    #[test]
    fn a_room_is_shown_at_a_message_only_if_it_was_kept() {
        let kept = items(7, &["-", "$1", "$2"]);
        assert!(has_event(&kept, "$1"));
        assert!(!has_event(&kept, "$3"));
        // The number of an item is no event.
        assert!(!has_event(&kept, "7"));
    }

    #[test]
    fn looking_at_a_kept_room_does_not_take_it() {
        let mut left = rooms(&["!a", "!b"]);
        assert_eq!(left.get("!a"), Some(&0));
        assert_eq!(left.get("!c"), None);
        assert_eq!(left.take("!a"), Some(0));
        assert_eq!(left.get("!a"), None);
    }

    fn rooms(ids: &[&str]) -> LeftRooms<u32> {
        let mut rooms = LeftRooms::default();
        rooms.belong_to(Some("@me:x"));
        for (ix, id) in ids.iter().enumerate() {
            rooms.keep((*id).to_owned(), ix as u32);
        }
        rooms
    }

    #[test]
    fn a_room_is_given_back_once_as_it_was_left_last() {
        let mut left = rooms(&["!a", "!b", "!a"]);
        assert_eq!(left.take("!a"), Some(2));
        assert_eq!(left.take("!a"), None);
        assert_eq!(left.take("!b"), Some(1));
    }

    #[test]
    fn the_rooms_left_longest_ago_are_forgotten() {
        let ids: Vec<String> = (0..=MAX_LEFT_ROOMS).map(|n| format!("!{n}")).collect();
        let mut left = rooms(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(left.take("!0"), None);
        assert_eq!(left.take("!1"), Some(1));
    }

    #[test]
    fn what_is_read_ahead_replaces_the_same_room_or_the_oldest() {
        let ids: Vec<String> = (0..MAX_LEFT_ROOMS).map(|n| format!("!{n}")).collect();
        let mut left = rooms(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        left.offer("!1".into(), 99);
        assert_eq!(left.rooms.len(), MAX_LEFT_ROOMS);
        left.offer("!new".into(), 100);
        assert_eq!(left.rooms.len(), MAX_LEFT_ROOMS);
        assert_eq!(left.take("!0"), None);
        assert_eq!(left.take("!1"), Some(99));
        assert_eq!(left.take("!new"), Some(100));
    }

    #[test]
    fn some_screens_of_the_newest_messages_are_kept() {
        assert_eq!(first_kept(10, |_| true), 0);
        assert_eq!(first_kept(1000, |_| true), 1000 - KEPT_ROWS);
        // Every other item is hidden.
        assert_eq!(first_kept(1000, |ix| ix % 2 == 1), 1001 - 2 * KEPT_ROWS);
        assert_eq!(first_kept(1000, |_| false), 1000 - MAX_KEPT_ITEMS);
        assert_eq!(first_kept(0, |_| true), 0);
    }

    #[test]
    fn another_account_does_not_see_them() {
        let mut left = rooms(&["!a"]);
        left.belong_to(Some("@me:x"));
        assert_eq!(left.rooms.len(), 1);
        assert!(!left.are_of(Some("@other:x")));
        left.belong_to(Some("@other:x"));
        assert_eq!(left.take("!a"), None);
    }
}
