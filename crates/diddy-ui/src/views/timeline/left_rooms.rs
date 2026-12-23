//! The rooms that were open last, as they were shown: going back to one shows
//! its messages in the same frame, while the core opens the room and brings
//! what is new.

use std::collections::VecDeque;
use std::rc::Rc;

use diddy_core::{EventItem, RoomIntroInfo, RoomPermissions, RoomSenders, TimelineItem};
use gpui::{Context, ListOffset};

use super::TimelineView;
use crate::views::message_body::Bodies;

/// Rooms kept. Going back and forth between a few is what has to be instant.
const MAX_LEFT_ROOMS: usize = 8;

/// The most messages kept of a room: one whose history was scrolled back far
/// is loaded again instead of keeping all of it twice.
const MAX_KEPT_ITEMS: usize = 600;

/// What the timeline shows of a room.
pub(super) struct LeftRoom {
    pub items: Vec<TimelineItem>,
    pub event_rcs: Vec<Option<Rc<EventItem>>>,
    pub rich: Bodies,
    pub senders: RoomSenders,
    pub permissions: RoomPermissions,
    pub pinned: Vec<String>,
    pub intro: Option<RoomIntroInfo>,
    pub reached_start: bool,
    pub hide_after: Option<u64>,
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

    pub fn take(&mut self, room_id: &str) -> Option<T> {
        let ix = self.rooms.iter().position(|(id, _)| id == room_id)?;
        self.rooms.remove(ix).map(|(_, room)| room)
    }
}

/// Where the row that was at the top of the view is in `items`, by its id.
fn row_of(items: &[TimelineItem], id: &str) -> Option<usize> {
    items.iter().position(|item| item.id == id)
}

impl TimelineView {
    /// Keeps what is shown of the open room, which is about to be left. Only
    /// the live timeline: one opened at an event is no place to come back to.
    pub(super) fn keep_left_room(&mut self, room_id: String) {
        if !self.loaded || self.focused || self.items.len() > MAX_KEPT_ITEMS {
            return;
        }
        self.left_rooms.keep(
            room_id,
            LeftRoom {
                items: std::mem::take(&mut self.items),
                event_rcs: std::mem::take(&mut self.event_rcs),
                rich: std::mem::take(&mut self.rich),
                senders: std::mem::take(&mut self.senders),
                permissions: self.permissions,
                pinned: std::mem::take(&mut self.pinned),
                intro: self.intro.take(),
                reached_start: self.reached_start,
                hide_after: self.hide_after,
            },
        );
    }

    /// Shows `room_id` as it was left, if it is one of the last ones, until
    /// the core answers. The caller has cleared the room before.
    pub(super) fn show_left_room(&mut self, room_id: &str) {
        let Some(room) = self.left_rooms.take(room_id) else {
            return;
        };
        self.items = room.items;
        self.event_rcs = room.event_rcs;
        if self.event_rcs.len() != self.items.len() {
            self.event_rcs.resize(self.items.len(), None);
        }
        self.index.rebuild(&self.items);
        self.invalidate_readers();
        self.rich = room.rich;
        self.senders = room.senders;
        self.permissions = room.permissions;
        self.pinned = room.pinned;
        self.intro = room.intro;
        self.reached_start = room.reached_start;
        self.hide_after = room.hide_after;
        self.list.reset(self.items.len());
        self.refresh_runs();
        self.loaded = true;
        self.awaits_snapshot = true;
    }

    /// Replaces what was kept with the core's `items`. If the reader has
    /// scrolled up meanwhile, the row at the top of the view stays there.
    pub(super) fn take_over(&mut self, items: &[TimelineItem], cx: &mut Context<Self>) {
        self.awaits_snapshot = false;
        // The core may have built the timeline again since, with only the
        // newest messages: older ones are asked for again.
        self.reached_start = false;
        if self.items == items {
            return;
        }
        let top = self.list.logical_scroll_top();
        let anchor = (!self.at_bottom)
            .then(|| self.items.get(top.item_ix))
            .flatten()
            .and_then(|item| row_of(items, &item.id));
        self.items = items.to_vec();
        self.hover.clear();
        self.event_rcs = vec![None; self.items.len()];
        self.index.rebuild(&self.items);
        self.invalidate_readers();
        self.list.reset(self.items.len());
        if let Some(item_ix) = anchor {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            });
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn another_account_does_not_see_them() {
        let mut left = rooms(&["!a"]);
        left.belong_to(Some("@me:x"));
        assert_eq!(left.rooms.len(), 1);
        assert!(!left.are_of(Some("@other:x")));
        left.belong_to(Some("@other:x"));
        assert_eq!(left.take("!a"), None);
    }
}
