//! Which rooms have their newest messages at hand before anybody opens them, so that a tap shows
//! them in the same frame. The store has them, but reading a room from it takes a phone a moment.

use std::collections::HashMap;

use diddy_core::{RoomSummary, rooms_to_prepare};

/// The rooms at the top of the list, which are the ones people go to.
pub const WARM_ROOMS: usize = 12;

#[derive(Clone, Debug, Default)]
pub struct WarmRooms {
    /// The last activity of each room when its messages were read.
    read: HashMap<String, Option<u64>>,
    /// The room whose messages are being read. Only one at a time: this is guesswork and must not
    /// get into the way of what the user does.
    reading: Option<String>,
}

impl WarmRooms {
    /// The room to read next, if any: one with activity that has not been read. Not the `open`
    /// one, whose messages are there.
    pub fn next(&mut self, rooms: &[RoomSummary], open: Option<&str>) -> Option<String> {
        if self.reading.is_some() {
            return None;
        }
        let next = rooms_to_prepare(rooms, WARM_ROOMS)
            .into_iter()
            .filter(|id| Some(id.as_str()) != open)
            .find_map(|id| {
                let room = rooms.iter().find(|room| room.id == id)?;
                (self.read.get(&id) != Some(&room.recency)).then_some((id, room.recency))
            });
        let (id, recency) = next?;
        self.read.insert(id.clone(), recency);
        self.reading = Some(id.clone());
        Some(id)
    }

    /// The messages of `room` were read, or could not be. Whether they are to be kept: not if the
    /// room was opened meanwhile, which has shown newer ones.
    pub fn done(&mut self, room: &str) -> bool {
        self.reading.take_if(|reading| reading == room).is_some()
    }

    /// The user opens or leaves `room`: what is on screen is what will be shown again.
    pub fn visited(&mut self, room: &str, rooms: &[RoomSummary]) {
        self.reading.take_if(|reading| reading == room);
        if let Some(room) = rooms.iter().find(|listed| listed.id == room) {
            self.read.insert(room.id.clone(), room.recency);
        }
    }

    /// Another account, or nobody is signed in.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str, recency: u64) -> RoomSummary {
        RoomSummary {
            id: id.to_owned(),
            recency: Some(recency),
            ..Default::default()
        }
    }

    /// Reads all there is to read.
    fn all(warm: &mut WarmRooms, rooms: &[RoomSummary], open: Option<&str>) -> Vec<String> {
        std::iter::from_fn(|| {
            let next = warm.next(rooms, open)?;
            assert_eq!(warm.next(rooms, open), None, "one at a time");
            assert!(warm.done(&next));
            Some(next)
        })
        .collect()
    }

    #[test]
    fn the_top_rooms_are_read_once_and_again_after_news() {
        let mut warm = WarmRooms::default();
        let mut rooms = vec![room("!a", 3), room("!b", 2), room("!open", 9)];
        assert_eq!(all(&mut warm, &rooms, Some("!open")), ["!a", "!b"]);
        assert!(all(&mut warm, &rooms, Some("!open")).is_empty());
        rooms[1].recency = Some(10);
        assert_eq!(all(&mut warm, &rooms, Some("!open")), ["!b"]);
    }

    #[test]
    fn only_so_many_rooms_are_read() {
        let rooms: Vec<_> = (0..99).map(|n| room(&format!("!{n}"), n)).collect();
        assert_eq!(
            all(&mut WarmRooms::default(), &rooms, None).len(),
            WARM_ROOMS
        );
    }

    #[test]
    fn a_room_opened_meanwhile_keeps_what_it_showed() {
        let mut warm = WarmRooms::default();
        let rooms = [room("!a", 1)];
        assert_eq!(warm.next(&rooms, None).as_deref(), Some("!a"));
        warm.visited("!a", &rooms);
        assert!(!warm.done("!a"));
        // Left with everything read.
        assert_eq!(warm.next(&rooms, None), None);
        warm.clear();
        assert_eq!(warm.next(&rooms, None).as_deref(), Some("!a"));
    }
}
