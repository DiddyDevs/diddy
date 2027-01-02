//! Where the user has been: what Back and Forward go through, and what the
//! quick switcher offers first.
//!
//! Kept free of GPUI so that it can be tested.

use diddy_core::{RoomSummary, SpaceSummary};

use crate::rail::{self, RailSelection};
use crate::state::Page;

/// How many places there are to go back to.
const MAX_PLACES: usize = 50;
/// How many visited rooms are remembered.
const MAX_ROOMS: usize = 20;

/// What the window shows: the rail entry, the room open in it and the page
/// over that.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub rail: RailSelection,
    pub room: Option<String>,
    pub page: Option<Page>,
}

impl Place {
    /// Whether the place can still be shown: its space, room and lobby are
    /// there.
    pub fn is_reachable(&self, rooms: &[RoomSummary], spaces: &[SpaceSummary]) -> bool {
        let space = |id: &String| spaces.iter().any(|space| &space.id == id);
        rail::is_valid(&self.rail, spaces)
            && self
                .room
                .as_ref()
                .is_none_or(|id| rooms.iter().any(|room| &room.id == id))
            && match &self.page {
                Some(Page::Lobby(id)) => space(id),
                _ => true,
            }
    }

    /// Starting a chat is a step on the way to it, not somewhere to go back
    /// to.
    fn is_kept(&self) -> bool {
        self.page != Some(Page::CreateChat)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Back,
    Forward,
}

#[derive(Clone, Debug, Default)]
pub struct Visits {
    /// The places before `now`, the latest last.
    back: Vec<Place>,
    now: Place,
    /// The places gone back from, the next one last.
    forward: Vec<Place>,
    /// The visited rooms, the latest first.
    rooms: Vec<String>,
}

impl Visits {
    /// Start here without adding the initial Home screen to Back.
    pub fn restored(&mut self, place: Place) {
        self.now = place;
        self.remember_room();
    }

    /// The user went to `place`.
    pub fn visited(&mut self, place: Place) {
        if place == self.now || !place.is_kept() {
            return;
        }
        let left = std::mem::replace(&mut self.now, place);
        keep(&mut self.back, left);
        self.forward.clear();
        self.remember_room();
    }

    /// Goes back or forward to the next place that `reachable` allows, and
    /// forgets those on the way that it does not. `here` is what is on
    /// screen. `None` if there is nowhere to go.
    pub fn step(
        &mut self,
        direction: Direction,
        here: &Place,
        reachable: impl Fn(&Place) -> bool,
    ) -> Option<Place> {
        // Back from what is no place of its own is the place under it.
        if direction == Direction::Back && !here.is_kept() && reachable(&self.now) {
            return Some(self.now.clone());
        }
        let (from, to) = match direction {
            Direction::Back => (&mut self.back, &mut self.forward),
            Direction::Forward => (&mut self.forward, &mut self.back),
        };
        while let Some(place) = from.pop() {
            if place != self.now && reachable(&place) {
                keep(to, std::mem::replace(&mut self.now, place));
                self.remember_room();
                return Some(self.now.clone());
            }
        }
        None
    }

    /// How many times [`Self::step`] can go back from `here`.
    #[cfg(any(target_family = "wasm", test))]
    pub fn back_len(&self, here: &Place, reachable: impl Fn(&Place) -> bool) -> usize {
        let mut last = &self.now;
        let mut steps = usize::from(!here.is_kept() && reachable(last));
        for place in self.back.iter().rev() {
            if place != last && reachable(place) {
                last = place;
                steps += 1;
            }
        }
        steps
    }

    /// The visited rooms, the latest first.
    pub fn recent_rooms(&self) -> &[String] {
        &self.rooms
    }

    /// Forgets everything, as when signing out.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// A room under a page is not looked at.
    fn remember_room(&mut self) {
        if self.now.page.is_none()
            && let Some(room) = &self.now.room
        {
            self.rooms.retain(|id| id != room);
            self.rooms.insert(0, room.clone());
            self.rooms.truncate(MAX_ROOMS);
        }
    }
}

/// Adds to a side of the history, which forgets the oldest place when full.
fn keep(places: &mut Vec<Place>, place: Place) {
    places.push(place);
    if places.len() > MAX_PLACES {
        places.remove(0);
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str) -> Place {
        Place {
            room: Some(id.to_owned()),
            ..Default::default()
        }
    }

    fn page(page: Page) -> Place {
        Place {
            page: Some(page),
            ..Default::default()
        }
    }

    fn step(visits: &mut Visits, direction: Direction) -> Option<Place> {
        let here = visits.now.clone();
        visits.step(direction, &here, |_| true)
    }

    #[test]
    fn back_and_forward_go_through_the_places_in_order() {
        let mut visits = Visits::default();
        for place in [room("!a"), room("!a"), room("!b")] {
            visits.visited(place);
        }
        assert_eq!(step(&mut visits, Direction::Forward), None);
        assert_eq!(step(&mut visits, Direction::Back), Some(room("!a")));
        // Home, as at the start.
        assert_eq!(step(&mut visits, Direction::Back), Some(Place::default()));
        assert_eq!(step(&mut visits, Direction::Back), None);
        assert_eq!(step(&mut visits, Direction::Forward), Some(room("!a")));
        assert_eq!(step(&mut visits, Direction::Forward), Some(room("!b")));
    }

    #[test]
    fn only_so_many_places_and_rooms_are_kept() {
        let mut visits = Visits::default();
        for i in 0..MAX_PLACES + 10 {
            visits.visited(room(&format!("!{i}")));
        }
        assert_eq!(visits.back.len(), MAX_PLACES);
        assert_eq!(visits.recent_rooms().len(), MAX_ROOMS);
        assert_eq!(visits.recent_rooms()[0], format!("!{}", MAX_PLACES + 9));
        // The oldest went first.
        assert_eq!(visits.back[0], room("!9"));
    }

    #[test]
    fn a_room_visited_again_is_the_latest_one() {
        let mut visits = Visits::default();
        for place in [room("!a"), room("!b"), room("!a")] {
            visits.visited(place);
        }
        assert_eq!(visits.recent_rooms(), ["!a", "!b"]);
        step(&mut visits, Direction::Back);
        assert_eq!(visits.recent_rooms(), ["!b", "!a"]);
        // Under a page it is not looked at.
        visits.visited(Place {
            page: Some(Page::Explore),
            ..room("!c")
        });
        assert_eq!(visits.recent_rooms(), ["!b", "!a"]);
    }

    #[test]
    fn starting_a_chat_is_no_place_and_back_leaves_it() {
        let mut visits = Visits::default();
        visits.visited(room("!a"));
        visits.visited(page(Page::CreateChat));
        assert_eq!(visits.now, room("!a"));
        let here = page(Page::CreateChat);
        assert_eq!(
            visits.step(Direction::Back, &here, |_| true),
            Some(room("!a"))
        );
        // Nothing was used up by it.
        assert_eq!(step(&mut visits, Direction::Back), Some(Place::default()));
    }

    #[test]
    fn places_that_are_gone_are_skipped_for_good() {
        let mut visits = Visits::default();
        for place in [room("!a"), room("!gone"), room("!a"), room("!b")] {
            visits.visited(place);
        }
        let there = |place: &Place| place.room.as_deref() != Some("!gone");
        let here = room("!b");
        assert_eq!(visits.step(Direction::Back, &here, there), Some(room("!a")));
        // The other `!a` is where one is already.
        assert_eq!(
            visits.step(Direction::Back, &here, there),
            Some(Place::default())
        );
    }

    #[test]
    fn back_len_counts_the_steps_there_are() {
        let mut visits = Visits::default();
        for place in [room("!a"), room("!gone"), room("!a"), room("!b")] {
            visits.visited(place);
        }
        let there = |place: &Place| place.room.as_deref() != Some("!gone");
        // The two `!a` with what is gone between them are one step.
        assert_eq!(visits.back_len(&room("!b"), there), 2);
        assert_eq!(visits.back_len(&page(Page::CreateChat), there), 3);
        visits.step(Direction::Back, &room("!b"), there);
        assert_eq!(visits.back_len(&room("!a"), there), 1);
        visits.step(Direction::Back, &room("!a"), there);
        assert_eq!(visits.back_len(&Place::default(), there), 0);
    }

    #[test]
    fn a_place_needs_its_space_its_room_and_its_lobby() {
        let rooms = [RoomSummary {
            id: "!a".into(),
            ..Default::default()
        }];
        let spaces = [SpaceSummary {
            id: "!s".into(),
            name: "Space".into(),
            avatar_url: None,
            topic: None,
            parent_ids: Vec::new(),
            children: Vec::new(),
        }];
        let there = |place: Place| place.is_reachable(&rooms, &spaces);
        assert!(there(Place::default()));
        assert!(there(room("!a")));
        assert!(!there(room("!gone")));
        assert!(there(page(Page::Lobby("!s".into()))));
        assert!(!there(page(Page::Lobby("!gone".into()))));
        assert!(!there(Place {
            rail: RailSelection::Space("!gone".into()),
            ..Default::default()
        }));
    }
}
