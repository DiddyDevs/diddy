//! The member lists of the rooms looked at last, so that going back to one shows it at once while
//! it is read again.

use std::sync::Arc;

use crate::membership::RoomMembers;

const MOST_ROOMS: usize = 4;

/// Of all rooms together, some megabytes. A room with more is not kept.
const MOST_MEMBERS: usize = 20_000;

/// Only lists without those who left or were banned: an older one must not answer for them.
#[derive(Default)]
pub(super) struct Recent {
    /// The latest first.
    lists: Vec<(String, Arc<RoomMembers>)>,
    /// Counts the sessions, as a watcher of the one before can still be at work when it ends.
    session: u64,
}

impl Recent {
    pub(super) fn session(&self) -> u64 {
        self.session
    }

    pub(super) fn get(&mut self, session: u64, room_id: &str) -> Option<Arc<RoomMembers>> {
        if session != self.session {
            return None;
        }
        let index = self.lists.iter().position(|(id, _)| id == room_id)?;
        self.lists[..=index].rotate_right(1);
        Some(self.lists[0].1.clone())
    }

    pub(super) fn keep(&mut self, session: u64, room_id: &str, list: Arc<RoomMembers>) {
        if session != self.session {
            return;
        }
        self.forget(room_id);
        if list.members.len() > MOST_MEMBERS {
            return;
        }
        self.lists.insert(0, (room_id.to_owned(), list));
        self.lists.truncate(MOST_ROOMS);
        let mut total = 0;
        self.lists.retain(|(_, list)| {
            total += list.members.len();
            total <= MOST_MEMBERS
        });
    }

    pub(super) fn forget(&mut self, room_id: &str) {
        self.lists.retain(|(id, _)| id != room_id);
    }

    pub(super) fn release(&mut self) {
        self.lists = Vec::new();
    }

    /// Nothing of this session is kept or given out from now on.
    pub(super) fn end_session(&mut self) {
        self.release();
        self.session += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::membership::{MemberSummary, Membership};

    fn list(members: usize) -> Arc<RoomMembers> {
        let member = MemberSummary {
            user_id: String::new(),
            display_name: None,
            avatar_url: None,
            power_level: 0,
            membership: Membership::Joined,
            since: None,
            bot: false,
            reason: None,
        };
        Arc::new(RoomMembers {
            members: vec![member; members],
            ..RoomMembers::default()
        })
    }

    fn rooms(recent: &Recent) -> Vec<&str> {
        recent.lists.iter().map(|(id, _)| id.as_str()).collect()
    }

    #[test]
    fn the_rooms_looked_at_last_are_kept() {
        let mut recent = Recent::default();
        for room in ["a", "b", "c", "d"] {
            recent.keep(0, room, list(1));
        }
        assert!(recent.get(0, "a").is_some());
        assert_eq!(rooms(&recent), ["a", "d", "c", "b"]);
        recent.keep(0, "e", list(1));
        assert_eq!(rooms(&recent), ["e", "a", "d", "c"]);
        assert!(recent.get(0, "b").is_none());

        // A newer list takes the place of the older one.
        recent.keep(0, "d", list(2));
        assert_eq!(rooms(&recent), ["d", "e", "a", "c"]);
        assert_eq!(recent.get(0, "d").unwrap().members.len(), 2);
    }

    #[test]
    fn big_rooms_leave_space_for_fewer() {
        let mut recent = Recent::default();
        recent.keep(0, "a", list(MOST_MEMBERS / 2));
        recent.keep(0, "b", list(MOST_MEMBERS / 2));
        assert_eq!(rooms(&recent), ["b", "a"]);
        recent.keep(0, "c", list(1));
        assert_eq!(rooms(&recent), ["c", "b"]);

        // One that became too big is not kept, and neither is its older list.
        recent.keep(0, "b", list(MOST_MEMBERS + 1));
        assert_eq!(rooms(&recent), ["c"]);
    }

    #[test]
    fn released_lists_are_freed() {
        let mut recent = Recent::default();
        let kept = list(1);
        recent.keep(0, "a", kept.clone());
        assert_eq!(Arc::strong_count(&kept), 2);
        recent.release();
        assert_eq!(Arc::strong_count(&kept), 1);
        // The session goes on.
        recent.keep(0, "a", kept);
        assert!(recent.get(0, "a").is_some());
    }

    #[test]
    fn a_watcher_of_the_session_before_neither_keeps_nor_gets_a_list() {
        let mut recent = Recent::default();
        let before = recent.session();
        recent.keep(before, "a", list(1));
        recent.end_session();
        assert!(recent.get(recent.session(), "a").is_none());
        recent.keep(before, "a", list(1));
        assert!(rooms(&recent).is_empty());
        recent.keep(recent.session(), "a", list(1));
        assert!(recent.get(before, "a").is_none());
        assert!(recent.get(recent.session(), "a").is_some());
    }
}
