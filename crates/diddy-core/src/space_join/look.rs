//! What auto-join remembers of its last look at a space, so that it only asks
//! the server for the tree again when there may be something new in it.
//!
//! A room added to the space, or to a sub-space the user is in, reaches the
//! store as an `m.space.child` event. That is enough to know when to ask,
//! however the event came: while Diddy ran, during another look, or while it
//! was closed. What nothing tells are the rooms added to a sub-space the user
//! is not in, so a tree with one of those is asked for every hour.
//!
//! Pure; `space_join` reads the store, asks and joins.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::HierarchyRoom;

/// How long a look is good for when only the server can tell what is new:
/// there is a sub-space the user is not in, or a room that could not be joined.
pub const UNSURE_MS: u64 = 60 * 60 * 1000;
/// How long every other look is good for. A room of the space the server did
/// not show may have been opened to the user, which changes nothing here.
pub const SURE_MS: u64 = 24 * 60 * 60 * 1000;
/// A room added this recently that the server does not list is asked for again:
/// the server may not have caught up yet (its cache, federation).
pub const SETTLING_MS: u64 = 60 * 60 * 1000;

/// A room listed by the space or by a sub-space the user is in, as in the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Child {
    pub id: String,
    /// When its `m.space.child` was sent, in milliseconds.
    pub sent: u64,
}

/// The last look at a space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    at: u64,
    /// The rooms it speaks for.
    known: BTreeSet<String>,
    /// Only the server can tell whether there is something new.
    unsure: bool,
    /// The rooms it said to remember as seen. The settings hold another list
    /// after auto-join was turned off and on, or when they were not saved.
    seen: BTreeSet<String>,
}

impl Look {
    /// What to remember of an answer. `children` are the rooms the store had
    /// before the request, `unsure` as for [`UNSURE_MS`], and `seen` is what
    /// goes to the settings.
    pub fn new(
        rooms: &[HierarchyRoom],
        children: &[Child],
        unsure: bool,
        seen: &[String],
        now: u64,
    ) -> Self {
        let settled = children
            .iter()
            .filter(|child| now.saturating_sub(child.sent) >= SETTLING_MS)
            .map(|child| &child.id);
        Self {
            at: now,
            known: rooms
                .iter()
                .map(|room| &room.room_id)
                .chain(settled)
                .cloned()
                .collect(),
            unsure,
            seen: seen.iter().cloned().collect(),
        }
    }

    /// Whether nothing can be new since. `children` are the rooms the store has
    /// now, `seen` is what the settings hold.
    pub fn holds(&self, children: &[Child], seen: &[String], now: u64) -> bool {
        let good_for = if self.unsure { UNSURE_MS } else { SURE_MS };
        now.abs_diff(self.at) < good_for
            && children.iter().all(|child| self.known.contains(&child.id))
            && self.seen == seen.iter().cloned().collect()
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 10 * SURE_MS;

    fn room(id: &str) -> HierarchyRoom {
        HierarchyRoom {
            room_id: id.into(),
            is_space: false,
            open: true,
            via: Vec::new(),
        }
    }

    fn child(id: &str, sent: u64) -> Child {
        Child {
            id: id.into(),
            sent,
        }
    }

    fn look(unsure: bool) -> Look {
        Look::new(
            &[room("!a")],
            &[child("!a", 1)],
            unsure,
            &["!a".to_owned()],
            NOW,
        )
    }

    /// The requests of an account that has auto-join on for ten spaces, over
    /// three starts of eight hours each. It was one per space and look.
    #[test]
    fn a_space_in_which_nothing_happens_is_asked_for_once() {
        let children = [child("!a", 1)];
        let seen = ["!a".to_owned()];
        let mut looks: Vec<Option<Look>> = vec![None; 10];
        let mut requests = 0;
        for minutes in (0..3 * 8 * 60).step_by(10) {
            let now = NOW + minutes * 60 * 1000;
            for look in &mut looks {
                if look
                    .as_ref()
                    .is_none_or(|look| !look.holds(&children, &seen, now))
                {
                    requests += 1;
                    *look = Some(Look::new(&[room("!a")], &children, false, &seen, now));
                }
            }
        }
        assert_eq!(requests, 10);
    }

    #[test]
    fn a_new_room_ends_it() {
        let seen = ["!a".to_owned()];
        assert!(look(false).holds(&[child("!a", 1)], &seen, NOW));
        assert!(!look(false).holds(&[child("!a", 1), child("!b", 2)], &seen, NOW));
        // Taken out of the space: nothing to join.
        assert!(look(false).holds(&[], &seen, NOW));
    }

    #[test]
    fn it_is_good_for_a_day_or_an_hour() {
        let holds = |unsure, now| look(unsure).holds(&[], &["!a".to_owned()], now);
        assert!(holds(false, NOW + SURE_MS - 1));
        assert!(!holds(false, NOW + SURE_MS));
        assert!(holds(true, NOW + UNSURE_MS - 1));
        assert!(!holds(true, NOW + UNSURE_MS));
        // A clock that went back does not keep it for good.
        assert!(!holds(false, NOW - SURE_MS));
    }

    #[test]
    fn turning_auto_join_on_again_ends_it() {
        assert!(!look(false).holds(&[child("!a", 1)], &[], NOW));
    }

    #[test]
    fn a_new_room_the_server_does_not_list_yet_is_asked_for_again() {
        let old = child("!old", NOW - SETTLING_MS);
        let new = child("!new", NOW - SETTLING_MS + 1);
        let look = Look::new(&[], &[old.clone(), new.clone()], false, &[], NOW);
        // Gone, or closed to the user: a space often lists such a room for good.
        assert!(look.holds(&[old], &[], NOW));
        assert!(!look.holds(&[new], &[], NOW));
    }
}
