//! Which rooms have their newest messages at hand before anybody opens them, so that a tap shows
//! them in the same frame. The store has them, but reading a room from it takes a phone a moment.

use std::collections::BTreeMap;

use diddy_core::{RoomSummary, rooms_to_prepare};
use web_time::{Duration, Instant};

#[cfg(test)]
mod spec;

/// The rooms at the top of the list, which are the ones people go to.
pub const WARM_ROOMS: usize = 12;

/// How long a room rests between two reads. One that keeps getting messages would be read again
/// for each of them. Not longer, or it opens without its newest messages, which then jump in.
const REST: Duration = Duration::from_secs(6);

#[derive(Clone, Debug, Default)]
pub struct WarmRooms {
    read: BTreeMap<String, Read>,
    /// The room whose messages are being read. Only one at a time: this is guesswork and must not
    /// get into the way of what the user does.
    reading: Option<Reading>,
    /// When to look at the rooms the next time.
    planned: Option<Instant>,
}

#[derive(Clone, Debug, Default)]
struct Read {
    /// The last activity of the room whose messages are at hand.
    recency: Option<u64>,
    /// When they were read last; `None` if they were only on screen.
    at: Option<Instant>,
}

#[derive(Clone, Debug)]
struct Reading {
    room: String,
    /// The room was not opened meanwhile, which has shown newer messages.
    wanted: bool,
}

/// What to do about the rooms now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// To be followed by [`WarmRooms::done`].
    Read(String),
    /// All rooms with news rest: the first is ready after this time.
    Wait(Duration),
    /// Not before something changes.
    Nothing,
}

impl WarmRooms {
    /// Plans to look at the rooms after `wait`. Whether to set a timer for it, in place of the one
    /// there is: not if that goes off sooner.
    pub fn plan(&mut self, now: Instant, wait: Duration) -> bool {
        let at = now + wait;
        let sooner = self.planned.is_none_or(|planned| at < planned);
        if sooner {
            self.planned = Some(at);
        }
        sooner
    }

    /// The timer has gone off.
    pub fn woke(&mut self) {
        self.planned = None;
    }

    /// The room to read next, if any: one with activity that has not been read. Not the `open`
    /// one, whose messages are there, and none while no window is `active`: nobody is about to
    /// open one then.
    pub fn next(
        &mut self,
        rooms: &[RoomSummary],
        open: Option<&str>,
        active: bool,
        now: Instant,
    ) -> Next {
        if self.reading.is_some() || !active {
            return Next::Nothing;
        }
        let mut wait: Option<Duration> = None;
        for id in rooms_to_prepare(rooms, WARM_ROOMS) {
            let Some(room) = rooms.iter().find(|room| room.id == id) else {
                continue;
            };
            let read = self.read.get(&id);
            if Some(id.as_str()) == open || read.is_some_and(|read| read.recency == room.recency) {
                continue;
            }
            let rest = read.and_then(|read| read.at).map_or(Duration::ZERO, |at| {
                REST.saturating_sub(now.saturating_duration_since(at))
            });
            if rest.is_zero() {
                let read = Read {
                    recency: room.recency,
                    at: Some(now),
                };
                self.read.insert(id.clone(), read);
                self.reading = Some(Reading {
                    room: id.clone(),
                    wanted: true,
                });
                return Next::Read(id);
            }
            wait = Some(wait.map_or(rest, |wait| wait.min(rest)));
        }
        wait.map_or(Next::Nothing, Next::Wait)
    }

    /// The messages of `room` were read, or could not be. Whether they are to be kept: not if the
    /// room was opened meanwhile, which has shown newer ones.
    pub fn done(&mut self, room: &str) -> bool {
        self.reading
            .take_if(|reading| reading.room == room)
            .is_some_and(|reading| reading.wanted)
    }

    /// The user opens or leaves `room`: what is on screen is what will be shown again.
    pub fn visited(&mut self, room: &str, rooms: &[RoomSummary]) {
        if let Some(reading) = &mut self.reading
            && reading.room == room
        {
            reading.wanted = false;
        }
        if let Some(room) = rooms.iter().find(|listed| listed.id == room) {
            self.read.entry(room.id.clone()).or_default().recency = room.recency;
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

    /// Reads all there is to read at `now`.
    fn all(
        warm: &mut WarmRooms,
        rooms: &[RoomSummary],
        open: Option<&str>,
        now: Instant,
    ) -> Vec<String> {
        std::iter::from_fn(|| {
            let Next::Read(next) = warm.next(rooms, open, true, now) else {
                return None;
            };
            let meanwhile = warm.next(rooms, open, true, now);
            assert_eq!(meanwhile, Next::Nothing, "one at a time");
            assert!(warm.done(&next));
            Some(next)
        })
        .collect()
    }

    #[test]
    fn the_top_rooms_are_read_once_and_again_after_news() {
        let mut warm = WarmRooms::default();
        let mut rooms = vec![room("!a", 3), room("!b", 2), room("!open", 9)];
        let now = Instant::now();
        assert_eq!(all(&mut warm, &rooms, Some("!open"), now), ["!a", "!b"]);
        assert!(all(&mut warm, &rooms, Some("!open"), now).is_empty());
        rooms[1].recency = Some(10);
        let later = now + REST;
        assert_eq!(all(&mut warm, &rooms, Some("!open"), later), ["!b"]);
    }

    #[test]
    fn a_room_that_keeps_getting_messages_is_read_every_now_and_then() {
        let mut warm = WarmRooms::default();
        let mut rooms = vec![room("!busy", 1), room("!quiet", 1)];
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(all(&mut warm, &rooms, None, start).len(), 2);
        let mut read = Vec::new();
        for second in 1..=100_u64 {
            // A message every second for a minute.
            rooms[0].recency = Some(1 + second.min(60));
            if !all(&mut warm, &rooms, None, after(second)).is_empty() {
                read.push(second);
            }
        }
        // The last one too, once the room has rested.
        assert!(read.iter().copied().eq((6..=60).step_by(6)), "{read:?}");
        rooms[0].recency = Some(200);
        rooms[1].recency = Some(200);
        assert_eq!(all(&mut warm, &rooms, None, after(63)), ["!quiet"]);
        let rest = Next::Wait(Duration::from_secs(3));
        assert_eq!(warm.next(&rooms, None, true, after(63)), rest);
        assert_eq!(all(&mut warm, &rooms, None, after(66)), ["!busy"]);
    }

    #[test]
    fn nothing_is_read_while_no_window_is_active() {
        let mut warm = WarmRooms::default();
        let rooms = [room("!a", 1)];
        let now = Instant::now();
        assert_eq!(warm.next(&rooms, None, false, now), Next::Nothing);
        assert_eq!(all(&mut warm, &rooms, None, now), ["!a"]);
    }

    #[test]
    fn only_a_sooner_look_takes_the_place_of_the_one_planned() {
        let mut warm = WarmRooms::default();
        let now = Instant::now();
        let second = Duration::from_secs(1);
        assert!(warm.plan(now, REST));
        assert!(warm.plan(now, second));
        // A busy account puts it off no further.
        assert!(!warm.plan(now + second / 2, second));
        warm.woke();
        assert!(warm.plan(now + second, REST));
    }

    #[test]
    fn only_so_many_rooms_are_read() {
        let rooms: Vec<_> = (0..99).map(|n| room(&format!("!{n}"), n)).collect();
        assert_eq!(
            all(&mut WarmRooms::default(), &rooms, None, Instant::now()).len(),
            WARM_ROOMS
        );
    }

    #[test]
    fn a_room_opened_meanwhile_keeps_what_it_showed() {
        let mut warm = WarmRooms::default();
        let rooms = [room("!a", 1)];
        let now = Instant::now();
        let read = Next::Read("!a".to_owned());
        assert_eq!(warm.next(&rooms, None, true, now), read);
        warm.visited("!a", &rooms);
        assert!(!warm.done("!a"));
        // Left with everything read.
        assert_eq!(warm.next(&rooms, None, true, now), Next::Nothing);
        warm.clear();
        assert_eq!(warm.next(&rooms, None, true, now), read);
    }
}
