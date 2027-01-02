//! Which rooms have their newest messages at hand before anybody opens them, so that a tap shows
//! them in the same frame. The store has them, but reading a room from it takes a phone a moment.
//! A busy account always has news, so reading ahead is also limited in time: per room and overall.

use std::collections::HashMap;

use diddy_core::{RoomSummary, rooms_to_prepare};
use web_time::{Duration, Instant};

/// The rooms at the top of the list, which are the ones people go to.
pub const WARM_ROOMS: usize = 12;

/// A room is read ahead at most this often, however much happens in it.
const ROOM_INTERVAL: Duration = Duration::from_secs(30);
/// The pause after a read is this many times what the read took, so that reading ahead has a small
/// share of the time on a slow device too.
const PAUSES_PER_READ: u32 = 10;
/// Between two rooms, so that whatever the user does comes first.
const MIN_PAUSE: Duration = Duration::from_millis(50);
/// A read can seem to take very long, as when the app is suspended during it.
const MAX_PAUSE: Duration = Duration::from_secs(30);

fn pause_after(took: Duration) -> Duration {
    took.saturating_mul(PAUSES_PER_READ)
        .clamp(MIN_PAUSE, MAX_PAUSE)
}

/// Whether a timer for `wanted` replaces the one that is `due`: only to wake sooner, so that a
/// busy account does not put the wake-up off again and again.
pub fn sooner(due: Option<Instant>, wanted: Instant) -> bool {
    due.is_none_or(|due| wanted < due)
}

/// What to do now about reading ahead.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Read the messages of this room.
    Read(String),
    /// There is news, but it is too early: ask again after this long.
    Wait(Duration),
    /// Nothing until the rooms change or the running read is done.
    Nothing,
}

/// What is known of a room's messages.
#[derive(Clone, Debug, Default)]
struct Known {
    /// The last activity of the room when its messages were read or shown.
    recency: Option<u64>,
    /// When they were last read ahead.
    read_at: Option<Instant>,
}

#[derive(Clone, Debug, Default)]
pub struct WarmRooms {
    rooms: HashMap<String, Known>,
    /// The room whose messages are being read. Only one at a time: this is guesswork and must not
    /// get into the way of what the user does.
    reading: Option<String>,
    /// The end of the pause after the last read.
    rest_until: Option<Instant>,
}

impl WarmRooms {
    /// The room to read next, if any: one with activity that has not been read, and that was not
    /// read ahead a moment ago. Not the `open` one, whose messages are there.
    pub fn next(&mut self, rooms: &[RoomSummary], open: Option<&str>, now: Instant) -> Next {
        if self.reading.is_some() {
            return Next::Nothing;
        }
        // Until the first of the rooms with news may be read again.
        let mut wait: Option<Duration> = None;
        let due = rooms_to_prepare(rooms, WARM_ROOMS)
            .into_iter()
            .filter(|id| Some(id.as_str()) != open)
            .find_map(|id| {
                let room = rooms.iter().find(|room| room.id == id)?;
                let known = self.rooms.get(&id);
                if known.is_some_and(|known| known.recency == room.recency) {
                    return None;
                }
                if let Some(read_at) = known.and_then(|known| known.read_at) {
                    let left = ROOM_INTERVAL.saturating_sub(now.saturating_duration_since(read_at));
                    if !left.is_zero() {
                        wait = Some(wait.map_or(left, |wait| wait.min(left)));
                        return None;
                    }
                }
                Some((id, room.recency))
            });
        let rest = self
            .rest_until
            .map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
        let Some((id, recency)) = due else {
            return wait.map_or(Next::Nothing, |wait| Next::Wait(wait.max(rest)));
        };
        if !rest.is_zero() {
            return Next::Wait(rest);
        }
        let read_at = Some(now);
        self.rooms.insert(id.clone(), Known { recency, read_at });
        self.reading = Some(id.clone());
        Next::Read(id)
    }

    /// The messages of `room` were read, or could not be, which `took` this long. Whether they are
    /// to be kept: not if the room was opened meanwhile, which has shown newer ones.
    pub fn done(&mut self, room: &str, took: Duration, now: Instant) -> bool {
        self.rest_until = self.rest_until.max(Some(now + pause_after(took)));
        self.reading.take_if(|reading| reading == room).is_some()
    }

    /// The user opens or leaves `room`: what is on screen is what will be shown again.
    pub fn visited(&mut self, room: &str, rooms: &[RoomSummary]) {
        self.reading.take_if(|reading| reading == room);
        if let Some(room) = rooms.iter().find(|listed| listed.id == room) {
            self.rooms.entry(room.id.clone()).or_default().recency = room.recency;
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

    /// Reads all there is to read, each read taking no time.
    fn all(
        warm: &mut WarmRooms,
        rooms: &[RoomSummary],
        open: Option<&str>,
        now: &mut Instant,
    ) -> Vec<String> {
        std::iter::from_fn(|| {
            let Next::Read(next) = warm.next(rooms, open, *now) else {
                return None;
            };
            assert_eq!(warm.next(rooms, open, *now), Next::Nothing, "one at a time");
            assert!(warm.done(&next, Duration::ZERO, *now));
            *now += MIN_PAUSE;
            Some(next)
        })
        .collect()
    }

    fn read(id: &str) -> Next {
        Next::Read(id.to_owned())
    }

    #[test]
    fn the_top_rooms_are_read_once_and_again_after_news() {
        let mut warm = WarmRooms::default();
        let mut now = Instant::now();
        let mut rooms = vec![room("!a", 3), room("!b", 2), room("!open", 9)];
        assert_eq!(
            all(&mut warm, &rooms, Some("!open"), &mut now),
            ["!a", "!b"]
        );
        assert!(all(&mut warm, &rooms, Some("!open"), &mut now).is_empty());
        rooms[1].recency = Some(10);
        now += ROOM_INTERVAL;
        assert_eq!(all(&mut warm, &rooms, Some("!open"), &mut now), ["!b"]);
    }

    #[test]
    fn only_so_many_rooms_are_read() {
        let rooms: Vec<_> = (0..99).map(|n| room(&format!("!{n}"), n)).collect();
        let read = all(&mut WarmRooms::default(), &rooms, None, &mut Instant::now());
        assert_eq!(read.len(), WARM_ROOMS);
    }

    #[test]
    fn a_busy_room_is_read_once_per_interval() {
        let mut warm = WarmRooms::default();
        let start = Instant::now();
        let second = Duration::from_secs(1);
        assert_eq!(warm.next(&[room("!a", 1)], None, start), read("!a"));
        assert!(warm.done("!a", Duration::ZERO, start));
        let news = [room("!a", 2), room("!b", 1)];
        // The other rooms do not wait for it.
        assert_eq!(warm.next(&news, None, start + second), read("!b"));
        assert!(warm.done("!b", Duration::ZERO, start + second));
        assert_eq!(
            warm.next(&news, None, start + second * 10),
            Next::Wait(ROOM_INTERVAL - second * 10)
        );
        assert_eq!(warm.next(&news, None, start + ROOM_INTERVAL), read("!a"));
    }

    #[test]
    fn the_pause_follows_how_long_the_last_read_took() {
        let mut warm = WarmRooms::default();
        let start = Instant::now();
        let took = Duration::from_millis(200);
        let rooms = [room("!a", 2), room("!b", 1)];
        assert_eq!(warm.next(&rooms, None, start), read("!a"));
        // Also after a read that is not kept.
        warm.visited("!a", &rooms);
        assert!(!warm.done("!a", took, start));
        assert_eq!(warm.next(&rooms, None, start), Next::Wait(took * 10));
        assert_eq!(warm.next(&rooms, None, start + took * 10), read("!b"));

        assert_eq!(pause_after(Duration::ZERO), MIN_PAUSE);
        assert_eq!(pause_after(Duration::from_secs(3600)), MAX_PAUSE);
    }

    #[test]
    fn a_room_opened_meanwhile_keeps_what_it_showed() {
        let mut warm = WarmRooms::default();
        let now = Instant::now();
        let rooms = [room("!a", 1)];
        assert_eq!(warm.next(&rooms, None, now), read("!a"));
        warm.visited("!a", &rooms);
        assert!(!warm.done("!a", Duration::ZERO, now));
        // Left with everything read.
        assert_eq!(warm.next(&rooms, None, now), Next::Nothing);
        warm.clear();
        assert_eq!(warm.next(&rooms, None, now), read("!a"));
    }

    #[test]
    fn a_wake_up_is_only_moved_sooner() {
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        assert!(sooner(None, later));
        assert!(sooner(Some(later), now));
        assert!(!sooner(Some(now), later));
    }
}
