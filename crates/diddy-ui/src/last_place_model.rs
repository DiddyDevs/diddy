//! Where an account opens: what is kept of the place the user was last in, and when it is opened
//! again.
use diddy_core::{RoomSummary, SpaceSummary};
use serde::{Deserialize, Serialize};

use crate::rail::{self, RailSelection};
use crate::state::Page;
use crate::visits_model::Place;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPlace {
    /// The space of the rail entry; `None` for Home.
    space: Option<String>,
    room: Option<String>,
    /// The space whose lobby is open. A sub-space's lies over its parent's rail entry.
    lobby: Option<String>,
}

impl SavedPlace {
    /// `None` for a place that leaves the one saved before as it is.
    pub fn from_place(place: &Place) -> Option<Self> {
        let space = match &place.rail {
            RailSelection::Home => None,
            RailSelection::Space(id) => Some(id.clone()),
            RailSelection::Inbox => return None,
        };
        let (room, lobby) = match &place.page {
            None => (place.room.clone(), None),
            Some(Page::Lobby(id)) => (None, Some(id.clone())),
            Some(_) => return None,
        };
        Some(Self { space, room, lobby })
    }

    /// Whether the lists have all that [`Self::to_open`] would use.
    fn is_listed(&self, rooms: &[RoomSummary], spaces: &[SpaceSummary], phone: bool) -> bool {
        let known = |id: &String| spaces.iter().any(|space| space.id == *id);
        if !self.space.as_ref().is_none_or(known) {
            return false;
        }
        if phone {
            return true;
        }
        if let Some(lobby) = &self.lobby {
            return known(lobby);
        }
        let Some(id) = &self.room else { return true };
        let rail = self
            .space
            .clone()
            .map_or(RailSelection::Home, RailSelection::Space);
        rooms
            .iter()
            .find(|room| room.id == *id)
            .is_some_and(|room| {
                // The sub-space that lists it under the rail entry may still be missing.
                room.is_closed
                    || room.is_direct
                    || rail == RailSelection::Home
                    || rail::selection_showing(room, &rail, spaces) == rail
            })
    }

    /// The nearest to the saved place that is there: a space that is gone becomes Home, a lobby
    /// or room that is gone, or a chat that is closed, the list it was in. `None` for the start
    /// screen.
    pub fn to_open(
        &self,
        rooms: &[RoomSummary],
        spaces: &[SpaceSummary],
        phone: bool,
    ) -> Option<Place> {
        let known = |id: &&String| spaces.iter().any(|space| space.id == **id);
        let space = self.space.as_ref().filter(known);
        let mut place = Place {
            rail: space
                .cloned()
                .map_or(RailSelection::Home, RailSelection::Space),
            ..Place::default()
        };
        // On a phone either would cover the list.
        if !phone {
            if let Some(lobby) = &self.lobby {
                place.page = Some(lobby).filter(known).cloned().map(Page::Lobby);
            } else if let Some(id) = &self.room
                && let Some(room) = rooms.iter().find(|room| room.id == *id && !room.is_closed)
            {
                place.rail = rail::selection_showing(room, &place.rail, spaces);
                place.room = Some(id.clone());
            }
        }
        (place != Place::default()).then_some(place)
    }
}

/// What the sync has told of so far.
#[derive(Clone, Copy)]
pub struct Listing<'a> {
    pub rooms: &'a [RoomSummary],
    pub spaces: &'a [SpaceSummary],
    /// Nothing more is to come, see [`diddy_core::CoreEvent::RoomsListed`].
    pub whole: bool,
}

#[derive(Clone, Debug)]
struct Pending {
    /// The user's moves when the account showed up.
    moves: u64,
    /// `None` while the file is read.
    saved: Option<SavedPlace>,
}

#[derive(Clone, Debug, Default)]
pub struct Restore {
    /// Counts the logins, to tell a read that answers an earlier one.
    turn: u64,
    pending: Option<Pending>,
}

impl Restore {
    /// A session has shown up. Hand the saved place to [`Self::loaded`] with what this returns.
    pub fn start(&mut self, moves: u64) -> u64 {
        self.turn += 1;
        self.pending = Some(Pending { moves, saved: None });
        self.turn
    }

    pub fn loaded(&mut self, turn: u64, saved: Option<SavedPlace>) {
        if turn != self.turn {
            return;
        }
        match saved {
            Some(saved) => {
                if let Some(pending) = &mut self.pending {
                    pending.saved = Some(saved);
                }
            }
            // No file, or one that says nothing.
            None => self.pending = None,
        }
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The saved room of the login `turn`, for its timeline to be built while the lists still
    /// arrive. `None` once that login no longer restores, and where [`Self::take`] would open no
    /// room: on a phone, and for a lobby.
    pub fn room_to_prepare(&self, turn: u64, phone: bool) -> Option<&str> {
        if phone || self.turn != turn {
            return None;
        }
        let saved = self.pending.as_ref()?.saved.as_ref()?;
        saved.room.as_deref().filter(|_| saved.lobby.is_none())
    }

    pub fn clear(&mut self) {
        self.turn += 1;
        self.pending = None;
    }

    /// The place to open now, once. Waits while what was saved may still arrive, and gives up
    /// when the user, a notification or a link leads elsewhere.
    pub fn take(
        &mut self,
        listing: Listing<'_>,
        moves: u64,
        here: &Place,
        waiting: bool,
        link: bool,
        phone: bool,
    ) -> Option<Place> {
        let pending = self.pending.as_ref()?;
        let undisturbed = moves == pending.moves
            && here.rail == RailSelection::Home
            && here.room.is_none()
            && here.page.is_none()
            && !waiting
            && !link;
        if !undisturbed {
            self.pending = None;
            return None;
        }
        let saved = pending.saved.as_ref()?;
        if !(listing.whole || saved.is_listed(listing.rooms, listing.spaces, phone)) {
            return None;
        }
        let place = saved.to_open(listing.rooms, listing.spaces, phone);
        self.pending = None;
        place
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visits_model::{Direction, Visits};

    fn space(id: &str) -> SpaceSummary {
        SpaceSummary {
            id: id.into(),
            name: String::new(),
            avatar_url: None,
            topic: None,
            parent_ids: Vec::new(),
            children: Vec::new(),
        }
    }

    #[test]
    fn only_a_lobby_replaces_the_place_under_a_page() {
        let mut here = Place {
            room: Some("!r".into()),
            page: Some(Page::Explore),
            ..Default::default()
        };
        assert_eq!(SavedPlace::from_place(&here), None);
        here.page = Some(Page::Lobby("!s".into()));
        here.rail = RailSelection::Space("!s".into());
        let saved = SavedPlace::from_place(&here).unwrap();
        assert_eq!(
            saved.to_open(&[], &[space("!s")], false),
            Some(Place {
                room: None,
                ..here.clone()
            })
        );
        assert_eq!(
            saved.to_open(&[], &[space("!s")], true),
            Some(Place {
                rail: here.rail.clone(),
                ..Default::default()
            })
        );
        assert_eq!(saved.to_open(&[], &[], false), None);
        here.rail = RailSelection::Inbox;
        here.page = None;
        assert_eq!(SavedPlace::from_place(&here), None);
    }

    #[test]
    fn a_sub_space_lobby_keeps_the_rail_entry_it_lies_over() {
        let mut parent = space("!parent");
        parent.children = vec!["!child".into()];
        let mut child = space("!child");
        child.parent_ids = vec!["!parent".into()];
        let rail = RailSelection::Space("!parent".into());
        let here = Place {
            rail: rail.clone(),
            room: None,
            page: Some(Page::Lobby("!child".into())),
        };
        let saved = SavedPlace::from_place(&here).unwrap();
        let spaces = [parent.clone(), child];
        assert_eq!(saved.to_open(&[], &spaces, false), Some(here));
        let list = Some(Place {
            rail,
            ..Default::default()
        });
        // A phone shows the parent's list, and so does a desktop once the sub-space is gone.
        assert_eq!(saved.to_open(&[], &spaces, true), list);
        assert_eq!(saved.to_open(&[], &[parent], false), list);
    }

    #[test]
    fn a_closed_chat_is_not_opened_again() {
        let place = Place {
            room: Some("!dm".into()),
            ..Default::default()
        };
        let saved = SavedPlace::from_place(&place).unwrap();
        let mut chat = RoomSummary {
            id: "!dm".into(),
            is_direct: true,
            ..Default::default()
        };
        assert_eq!(
            saved.to_open(std::slice::from_ref(&chat), &[], false),
            Some(place)
        );
        // Closed here or on another device: the room list says so either way.
        chat.is_closed = true;
        assert_eq!(saved.to_open(&[chat], &[], false), None);
    }

    #[test]
    fn restore_only_what_is_still_joined() {
        let rail = RailSelection::Space("!s".into());
        let here = Place {
            rail: rail.clone(),
            room: Some("!r".into()),
            page: None,
        };
        let saved = SavedPlace::from_place(&here).unwrap();
        let rooms = [RoomSummary {
            id: "!r".into(),
            ..Default::default()
        }];
        let list = Some(Place {
            rail,
            ..Default::default()
        });
        assert_eq!(saved.to_open(&rooms, &[space("!s")], true), list);
        assert_eq!(saved.to_open(&[], &[space("!s")], false), list);
        assert_eq!(saved.to_open(&[], &[], false), None);
        let opened = saved.to_open(&rooms, &[], false).unwrap();
        assert_eq!(opened.rail, RailSelection::Home);
        assert_eq!(opened.room, here.room);
        let mut visits = Visits::default();
        visits.restored(opened.clone());
        assert_eq!(visits.step(Direction::Back, &opened, |_| true), None);
        visits.visited(Place::default());
        assert_eq!(
            visits.step(Direction::Back, &Place::default(), |_| true),
            Some(opened)
        );
    }

    #[test]
    fn a_partial_list_is_waited_through_until_the_room_is_in_it() {
        let place = Place {
            rail: RailSelection::Space("!s".into()),
            room: Some("!r".into()),
            page: None,
        };
        let mut restore = Restore::default();
        let turn = restore.start(0);
        let mut listed = space("!s");
        listed.children = vec!["!r".into()];
        let spaces = [listed];
        let other = RoomSummary {
            id: "!other".into(),
            ..Default::default()
        };
        let mut rooms = vec![other];
        let take = |restore: &mut Restore, rooms: &[RoomSummary], whole| {
            let listing = Listing {
                rooms,
                spaces: &spaces,
                whole,
            };
            restore.take(listing, 0, &Place::default(), false, false, false)
        };
        // The lists may be there before the file is read.
        assert_eq!(take(&mut restore, &rooms, false), None);
        restore.loaded(turn, SavedPlace::from_place(&place));
        assert_eq!(take(&mut restore, &rooms, false), None);
        rooms.push(RoomSummary {
            id: "!r".into(),
            parent_space_ids: vec!["!s".into()],
            ..Default::default()
        });
        assert_eq!(take(&mut restore, &rooms, false), Some(place.clone()));
        assert!(!restore.is_pending());

        // Never there: its space, once nothing more is to come.
        let turn = restore.start(0);
        restore.loaded(turn, SavedPlace::from_place(&place));
        rooms.pop();
        assert_eq!(take(&mut restore, &rooms, false), None);
        assert_eq!(
            take(&mut restore, &rooms, true),
            Some(Place {
                rail: place.rail.clone(),
                ..Default::default()
            })
        );
    }

    #[test]
    fn only_the_room_about_to_be_restored_is_prepared() {
        let saved = SavedPlace {
            room: Some("!r".into()),
            ..Default::default()
        };
        let mut restore = Restore::default();
        let turn = restore.start(0);
        assert_eq!(restore.room_to_prepare(turn, false), None);
        restore.loaded(turn, Some(saved.clone()));
        assert_eq!(restore.room_to_prepare(turn, false), Some("!r"));
        assert_eq!(restore.room_to_prepare(turn, true), None);

        // Another account showed up, and its own file has been read.
        let next = restore.start(0);
        restore.loaded(next, Some(saved.clone()));
        assert_eq!(restore.room_to_prepare(turn, false), None);
        restore.clear();
        assert_eq!(restore.room_to_prepare(next, false), None);

        for place in [
            SavedPlace::default(),
            SavedPlace {
                lobby: Some("!s".into()),
                ..saved
            },
        ] {
            let turn = restore.start(0);
            restore.loaded(turn, Some(place));
            assert_eq!(restore.room_to_prepare(turn, false), None);
        }
    }

    #[test]
    fn a_read_that_answers_late_counts_only_for_its_login() {
        let saved = SavedPlace {
            room: Some("!r".into()),
            ..Default::default()
        };
        let mut restore = Restore::default();
        let first = restore.start(0);
        let second = restore.start(0);
        restore.loaded(first, Some(saved.clone()));
        assert!(restore.pending.as_ref().is_some_and(|p| p.saved.is_none()));
        restore.clear();
        restore.loaded(second, Some(saved));
        assert!(!restore.is_pending());
        // No file: nothing to wait for.
        let third = restore.start(0);
        restore.loaded(third, None);
        assert!(!restore.is_pending());
    }
}
