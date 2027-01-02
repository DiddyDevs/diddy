//! Profile pictures that move: when the original of one is asked for, which of its frames are
//! kept, and what holds them still.
//!
//! A server's thumbnail often stands still, so the file itself has to be looked at. Not for every
//! picture that flies past in a list, only for one that stays on screen ([`Dwell`]). Its frames
//! are kept as small as they are shown and turn on one beat with those of all other pictures
//! ([`Cut`]), so a list of twelve draws no more often than a list of one.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::film_model::played_delay;

/// One whole-film decode. The same avatar can be evicted and loaded again while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decode(pub u64);

impl Decode {
    pub fn accepts(self, job: Decode) -> bool {
        self == job
    }
}

/// How long a picture is on screen before its original is asked for.
pub const DWELL_MS: u64 = 800;
/// How long after a failed download it is asked for again.
pub const RETRY_MS: u64 = 30_000;
/// A picture that was not drawn for this long was away. One at rest is drawn when [`DWELL_MS`]
/// are over.
const AWAY_MS: u64 = 2 * DWELL_MS;
/// How many pictures are remembered before those that are gone are forgotten.
const REMEMBERED: usize = 256;

#[derive(Clone, Copy, Debug)]
struct Seen {
    since: u64,
    last: u64,
    not_before: u64,
}

/// When to ask for the original of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Now,
    /// Draw it again in this many milliseconds.
    In(u64),
}

/// How long the pictures without an answer have been on screen.
#[derive(Clone, Debug)]
pub struct Dwell<K>(HashMap<K, Seen>);

impl<K> Default for Dwell<K> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K: Clone + Eq + Hash> Dwell<K> {
    /// `key` is on screen and nothing is known about its original.
    pub fn drawn(&mut self, key: &K, now: u64) -> Ask {
        if self.0.len() > REMEMBERED {
            self.0.retain(|_, seen| {
                now.saturating_sub(seen.last) <= AWAY_MS || seen.not_before > now
            });
        }
        let seen = self.0.entry(key.clone()).or_insert(Seen {
            since: now,
            last: now,
            not_before: 0,
        });
        if now.saturating_sub(seen.last) > AWAY_MS {
            seen.since = now;
        }
        seen.last = now;
        let due = (seen.since + DWELL_MS).max(seen.not_before);
        if now < due {
            return Ask::In(due - now);
        }
        self.0.remove(key);
        Ask::Now
    }

    /// The original of `key` could not be fetched.
    pub fn failed(&mut self, key: K, now: u64) {
        self.0.insert(
            key,
            Seen {
                since: now,
                last: now,
                not_before: now + RETRY_MS,
            },
        );
    }
}

/// The views that would move but lie under a sheet. They ask for no further frame, so they have to
/// be drawn again when it goes.
#[derive(Clone, Debug)]
pub struct Held<V>(HashSet<V>);

impl<V> Default for Held<V> {
    fn default() -> Self {
        Self(HashSet::new())
    }
}

impl<V: Eq + Hash> Held<V> {
    pub fn hold(&mut self, view: V) {
        self.0.extend([view]);
    }

    /// Whom to draw again now that what lies on top has changed.
    pub fn release(&mut self) -> impl Iterator<Item = V> + use<V> {
        std::mem::take(&mut self.0).into_iter()
    }
}

/// How many films are decoded at a time.
const AT_WORK: usize = 2;

/// Who has the next turn at work that only a few do at a time: whoever came last, as that is what
/// one looks at now.
#[derive(Clone, Debug)]
pub struct Turns<T> {
    places: usize,
    at_work: usize,
    waiting: Vec<T>,
}

/// The turns of the films.
impl<T> Default for Turns<T> {
    fn default() -> Self {
        Self::new(AT_WORK)
    }
}

impl<T> Turns<T> {
    /// Turns of which `places` are had at a time.
    pub fn new(places: usize) -> Self {
        Self {
            places,
            at_work: 0,
            waiting: Vec::new(),
        }
    }

    /// Gives `ticket` back if it is its turn at once.
    pub fn come(&mut self, ticket: T) -> Option<T> {
        if self.at_work < self.places {
            self.at_work += 1;
            return Some(ticket);
        }
        self.waiting.push(ticket);
        None
    }

    /// One is done. Whose turn it is now.
    pub fn leave(&mut self) -> Option<T> {
        let next = self.waiting.pop();
        if next.is_none() {
            self.at_work = self.at_work.saturating_sub(1);
        }
        next
    }
}

/// What a film may take: how often it turns and how many frames of it are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    pub beat_ms: u32,
    pub most: usize,
}

/// Fifteen pictures a second, as nameplates have. A list draws all of itself for each.
const PHONE_BEAT_MS: u32 = 66;
/// As exact as a GIF can say it.
const DESKTOP_BEAT_MS: u32 = 10;
const MOST_FRAMES: usize = 48;
const FEWEST_FRAMES: usize = 8;
/// All frames of a picture in a list, and of the big one on a profile.
const LIST_FILM_BYTES: usize = 3 * 1024 * 1024;
const BIG_FILM_BYTES: usize = 8 * 1024 * 1024;
const LIST_SIDE: u32 = 128;

/// The pace of a film whose frames are `side` pixels long and wide.
pub fn pace(side: u32, phone: bool) -> Pace {
    let budget = if side <= LIST_SIDE {
        LIST_FILM_BYTES
    } else {
        BIG_FILM_BYTES
    };
    let frame = (side as usize).pow(2).max(1) * 4;
    Pace {
        beat_ms: if phone {
            PHONE_BEAT_MS
        } else {
            DESKTOP_BEAT_MS
        },
        most: (budget / frame).clamp(FEWEST_FRAMES, MOST_FRAMES),
    }
}

/// Picks the frames of a film that are shown on the beat, as they are decoded. A film with too
/// many of them keeps its length and turns on every second beat, or every third.
pub struct Cut<F> {
    pace: Pace,
    step_ms: u32,
    /// The kept frames and when each starts.
    frames: Vec<(F, u64)>,
    end_ms: u64,
}

impl<F> Cut<F> {
    pub fn new(pace: Pace) -> Self {
        Self {
            pace,
            step_ms: pace.beat_ms.max(1),
            frames: Vec::new(),
            end_ms: 0,
        }
    }

    /// The next frame of the file, which `make` gets ready if it is kept.
    pub fn push(&mut self, delay_ms: u32, make: impl FnOnce() -> F) {
        let start = self.end_ms;
        self.end_ms += u64::from(played_delay(delay_ms));
        if self.steps(start, self.end_ms) > 0 {
            self.frames.push((make(), start));
        }
        while self.frames.len() > self.pace.most.max(1) {
            self.step_ms += self.pace.beat_ms.max(1);
            let steps: Vec<_> = self.shown().collect();
            let mut steps = steps.into_iter();
            self.frames.retain(|_| steps.next().is_some_and(|n| n > 0));
        }
    }

    /// How many steps begin in this time.
    fn steps(&self, from: u64, to: u64) -> u64 {
        let step = u64::from(self.step_ms);
        to.div_ceil(step) - from.div_ceil(step)
    }

    /// For how many steps each kept frame is shown: until the next one starts.
    fn shown(&self) -> impl Iterator<Item = u64> {
        let starts = self.frames.iter().map(|(_, start)| *start);
        let ends = starts.clone().skip(1).chain([self.end_ms]);
        starts.zip(ends).map(|(from, to)| self.steps(from, to))
    }

    /// The frames and how many milliseconds each is shown.
    pub fn done(self) -> Vec<(F, u32)> {
        let step = u64::from(self.step_ms);
        let shown: Vec<_> = self
            .shown()
            .map(|steps| u32::try_from(steps * step).unwrap_or(u32::MAX))
            .collect();
        let frames = self.frames.into_iter().map(|(frame, _)| frame);
        frames.zip(shown).collect()
    }
}

/// The part of a picture that a round one shows, as left, top and side: the middle.
pub fn middle(width: u32, height: u32) -> (u32, u32, u32) {
    let side = width.min(height);
    ((width - side) / 2, (height - side) / 2, side)
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reloading_an_avatar_rejects_the_previous_decode() {
        let pending = Decode(2);
        assert!(!pending.accepts(Decode(1)));
        assert!(pending.accepts(Decode(2)));
    }

    #[test]
    fn a_picture_that_stays_is_asked_for_and_one_that_flies_past_is_not() {
        let mut dwell = Dwell::default();
        assert_eq!(dwell.drawn(&"a", 1000), Ask::In(800));
        // Other things in its list draw it meanwhile.
        assert_eq!(dwell.drawn(&"a", 1300), Ask::In(500));
        assert_eq!(dwell.drawn(&"a", 1800), Ask::Now);
        assert_eq!(dwell.drawn(&"b", 1000), Ask::In(800));
        // Scrolled away, and back much later.
        assert_eq!(dwell.drawn(&"b", 9000), Ask::In(800));
    }

    #[test]
    fn a_failed_download_is_tried_again_after_a_while() {
        let mut dwell = Dwell::default();
        dwell.failed("a", 1000);
        assert_eq!(dwell.drawn(&"a", 1100), Ask::In(RETRY_MS - 100));
        assert_eq!(dwell.drawn(&"a", 2500), Ask::In(RETRY_MS - 1500));
        assert_eq!(dwell.drawn(&"a", 1000 + RETRY_MS), Ask::In(DWELL_MS));
        assert_eq!(dwell.drawn(&"a", 1000 + RETRY_MS + DWELL_MS), Ask::Now);
    }

    #[test]
    fn pictures_that_flew_past_are_forgotten() {
        let mut dwell = Dwell::default();
        for key in 0..10_000 {
            dwell.drawn(&key, key * 100);
        }
        assert!(dwell.0.len() <= REMEMBERED + 1);
    }

    #[test]
    fn two_decode_at_a_time_and_the_newest_is_next() {
        let mut turns = Turns::default();
        let at_once: Vec<_> = (0..5).filter_map(|ticket| turns.come(ticket)).collect();
        assert_eq!(at_once, [0, 1]);
        assert_eq!(turns.leave(), Some(4));
        assert_eq!(turns.come(5), None);
        let rest: Vec<_> = (0..5).map(|_| turns.leave()).collect();
        assert_eq!(rest, [Some(5), Some(3), Some(2), None, None]);
        // Everybody has left: two can come again.
        assert_eq!((turns.come(6), turns.come(7)), (Some(6), Some(7)));
        assert_eq!(turns.come(8), None);
    }

    #[test]
    fn turns_have_as_many_places_as_they_are_given() {
        let mut turns = Turns::new(3);
        let at_once: Vec<_> = (0..5).filter_map(|ticket| turns.come(ticket)).collect();
        assert_eq!(at_once, [0, 1, 2]);
        assert_eq!(turns.leave(), Some(4));
    }

    fn cut(delays: &[u32], beat_ms: u32, most: usize) -> Vec<(usize, u32)> {
        let mut cut = Cut::new(Pace { beat_ms, most });
        for (index, delay) in delays.iter().enumerate() {
            cut.push(*delay, || index);
        }
        cut.done()
    }

    #[test]
    fn frames_turn_on_the_beat() {
        // Faster than the beat: every other one.
        assert_eq!(cut(&[33; 6], 66, 48), [(0, 66), (2, 66), (4, 66)]);
        // Slower: all of them, some a beat longer than others.
        assert_eq!(
            cut(&[100; 4], 66, 48),
            [(0, 132), (1, 132), (2, 66), (3, 132)]
        );
        // A GIF as it is.
        assert_eq!(cut(&[20, 70, 0], 10, 48), [(0, 20), (1, 70), (2, 100)]);
    }

    #[test]
    fn a_long_film_loses_frames_and_not_its_length() {
        for (frames, delay) in [(500, 40), (60, 66), (49, 100), (3000, 20)] {
            let kept = cut(&vec![delay; frames], 66, 48);
            assert!(kept.len() <= 48 && kept.len() > 20, "{} kept", kept.len());
            let length: u32 = kept.iter().map(|(_, shown)| shown).sum();
            let own = frames as u32 * delay;
            // Up to one step more.
            assert!((own..own + own / 20).contains(&length), "{length} of {own}");
            assert!(kept.iter().all(|(_, shown)| shown % 66 == 0));
            assert!(kept.windows(2).all(|pair| pair[0].0 < pair[1].0));
        }
    }

    #[test]
    fn only_the_frames_that_are_kept_are_made() {
        let mut made = 0;
        let mut cut = Cut::new(Pace {
            beat_ms: 66,
            most: 48,
        });
        for _ in 0..30 {
            cut.push(20, || made += 1);
        }
        assert_eq!(made, 10);
    }

    #[test]
    fn the_films_of_a_list_stay_small() {
        for phone in [false, true] {
            for side in [32, 64, 96, 128, 256] {
                let pace = pace(side, phone);
                let bytes = pace.most * (side * side * 4) as usize;
                let budget = if side > LIST_SIDE {
                    BIG_FILM_BYTES
                } else {
                    LIST_FILM_BYTES
                };
                assert!(bytes <= budget && pace.most >= 24, "{side}: {pace:?}");
            }
        }
    }

    #[test]
    fn a_round_picture_shows_the_middle() {
        assert_eq!(middle(400, 200), (100, 0, 200));
        assert_eq!(middle(200, 301), (0, 50, 200));
        assert_eq!(middle(7, 7), (0, 0, 7));
    }
}
