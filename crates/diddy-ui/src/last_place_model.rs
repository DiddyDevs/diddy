//! What to open once the account and its first room list are both available.
use diddy_core::{RoomSummary, SpaceSummary};
use serde::{Deserialize, Serialize};

use crate::rail::{self, RailSelection};
use crate::state::Page;
use crate::visits_model::Place;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPlace {
    space: Option<String>,
    room: Option<String>,
    lobby: bool,
}

impl SavedPlace {
    pub fn from_place(place: &Place) -> Option<Self> {
        let space = match &place.rail {
            RailSelection::Home => None,
            RailSelection::Space(id) => Some(id.clone()),
            RailSelection::Inbox => return None,
        };
        match &place.page {
            None => Some(Self {
                space,
                room: place.room.clone(),
                lobby: false,
            }),
            // A subspace lobby can cover another room.
            Some(Page::Lobby(id)) => Some(Self {
                space: Some(id.clone()),
                room: None,
                lobby: true,
            }),
            Some(_) => None,
        }
    }

    pub fn to_open(
        &self,
        rooms: &[RoomSummary],
        spaces: &[SpaceSummary],
        phone: bool,
    ) -> Option<Place> {
        let space = self
            .space
            .as_ref()
            .filter(|id| spaces.iter().any(|s| s.id == **id));
        let mut place = Place {
            rail: space
                .cloned()
                .map_or(RailSelection::Home, RailSelection::Space),
            ..Place::default()
        };
        if !phone {
            if self.lobby {
                place.page = space.cloned().map(Page::Lobby);
            } else if let Some(id) = &self.room
                && let Some(room) = rooms.iter().find(|room| room.id == *id)
            {
                place.rail = rail::selection_showing(room, &place.rail, spaces);
                place.room = Some(id.clone());
            }
        }
        (place != Place::default()).then_some(place)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Restore {
    pending: Option<(SavedPlace, u64)>,
}

impl Restore {
    pub fn start(&mut self, saved: Option<SavedPlace>, moves: u64) {
        self.pending = saved.map(|place| (place, moves));
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn clear(&mut self) {
        self.pending = None;
    }

    pub fn take(
        &mut self,
        listed: bool,
        moves: u64,
        here: &Place,
        waiting: bool,
        link: bool,
    ) -> Option<SavedPlace> {
        if !listed {
            return None;
        }
        let (saved, at_login) = self.pending.take()?;
        (moves == at_login
            && here.rail == RailSelection::Home
            && here.room.is_none()
            && here.page.is_none()
            && !waiting
            && !link)
            .then_some(saved)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visits_model::{Direction, Visits};

    fn space() -> SpaceSummary {
        SpaceSummary {
            id: "!s".into(),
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
        let saved = SavedPlace::from_place(&here).unwrap();
        let rail = RailSelection::Space("!s".into());
        assert_eq!(
            saved.to_open(&[], &[space()], false),
            Some(Place {
                rail: rail.clone(),
                room: None,
                page: here.page.clone()
            })
        );
        assert_eq!(
            saved.to_open(&[], &[space()], true),
            Some(Place {
                rail,
                ..Default::default()
            })
        );
        assert_eq!(saved.to_open(&[], &[], false), None);
        here.rail = RailSelection::Inbox;
        here.page = None;
        assert_eq!(SavedPlace::from_place(&here), None);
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
        assert_eq!(saved.to_open(&rooms, &[space()], true), list);
        assert_eq!(saved.to_open(&[], &[space()], false), list);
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
}
