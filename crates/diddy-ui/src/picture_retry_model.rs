//! When a picture that could not be loaded is asked for again.
//!
//! A file that is no picture we can read stays one. One that did not come may
//! come the next time: the network was gone, or the server busy. It is asked
//! for again while something shows it, after a wait that grows with every
//! failure, and at once when the connection is back. A server that let a
//! hundred avatars fail gets them asked for a few at a time.

use std::collections::HashMap;
use std::hash::Hash;

#[cfg(test)]
mod spec;

/// The wait after the first failure; every further one doubles it.
const FIRST_WAIT_MS: u64 = 10_000;
const LONGEST_WAIT_MS: u64 = 10 * 60_000;
/// How many pictures are asked for again at the same time.
const AT_ONCE: usize = 4;

/// What became of a picture that was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome<T> {
    Ready(T),
    /// It came and cannot be read, which will not change.
    Broken,
    /// It did not come.
    Missing,
}

impl<T> Outcome<T> {
    /// `decoded` is what was made of the file, `None` if there was no file.
    pub fn of(decoded: Option<Option<T>>) -> Self {
        match decoded {
            Some(Some(picture)) => Self::Ready(picture),
            Some(None) => Self::Broken,
            None => Self::Missing,
        }
    }
}

fn wait_ms(failures: u32) -> u64 {
    let doubled = 1_u64.checked_shl(failures.saturating_sub(1));
    doubled
        .and_then(|times| FIRST_WAIT_MS.checked_mul(times))
        .map_or(LONGEST_WAIT_MS, |wait| wait.min(LONGEST_WAIT_MS))
}

#[derive(Clone, Debug)]
struct Missing {
    failures: u32,
    due_ms: u64,
    /// Drawn since it was looked for last, so there is someone to tell.
    wanted: bool,
    /// It is on its way again.
    trying: bool,
}

/// The pictures that did not come.
#[derive(Clone, Debug)]
pub struct Retries<K> {
    missing: HashMap<K, Missing>,
    at_once: usize,
}

impl<K> Default for Retries<K> {
    fn default() -> Self {
        Self {
            missing: HashMap::new(),
            at_once: AT_ONCE,
        }
    }
}

impl<K: Clone + Eq + Hash> Retries<K> {
    /// Whether `key`, which is drawn but not there, is to be loaded now.
    pub fn may_load(&mut self, key: &K, now_ms: u64) -> bool {
        let free = self.has_room();
        let Some(missing) = self.missing.get_mut(key) else {
            return true;
        };
        let now = free && !missing.trying && missing.due_ms <= now_ms;
        missing.trying |= now;
        missing.wanted = !now;
        now
    }

    /// `key` did not come.
    pub fn not_loaded(&mut self, key: K, now_ms: u64) {
        let missing = self.missing.entry(key).or_insert(Missing {
            failures: 0,
            due_ms: 0,
            wanted: false,
            trying: false,
        });
        missing.failures = missing.failures.saturating_add(1);
        missing.due_ms = now_ms.saturating_add(wait_ms(missing.failures));
        missing.trying = false;
    }

    /// `key` came, whatever is in it.
    pub fn arrived(&mut self, key: &K) {
        self.missing.remove(key);
    }

    /// Whether `key` did not come the last time it was asked for.
    pub fn is_missing(&self, key: &K) -> bool {
        self.missing.contains_key(key)
    }

    /// The connection is back, or it is another account's server that is
    /// asked: what failed before says nothing about now. Requests that still
    /// wait for the old connection take no room from new ones.
    pub fn start_over(&mut self, now_ms: u64) {
        for missing in self.missing.values_mut() {
            *missing = Missing {
                failures: 0,
                due_ms: now_ms,
                trying: false,
                ..*missing
            };
        }
    }

    /// How long until [`take_due`](Self::take_due) finds something. `None`
    /// also while enough are on their way: one of them ends first.
    pub fn next_ms(&self, now_ms: u64) -> Option<u64> {
        let wanted = self.missing.values().filter(|missing| missing.wanted);
        wanted
            .map(|missing| missing.due_ms.saturating_sub(now_ms))
            .min()
            .filter(|_| self.has_room())
    }

    /// The pictures to draw again now, which asks for them. Those that find
    /// no room then wait for the next time.
    pub fn take_due(&mut self, now_ms: u64) -> Vec<K> {
        if !self.has_room() {
            return Vec::new();
        }
        let due = self
            .missing
            .iter_mut()
            .filter(|(_, missing)| missing.wanted && missing.due_ms <= now_ms);
        due.map(|(key, missing)| {
            missing.wanted = false;
            key.clone()
        })
        .collect()
    }

    fn has_room(&self) -> bool {
        let trying = self.missing.values().filter(|missing| missing.trying);
        trying.count() < self.at_once
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_file_that_cannot_be_read_is_broken() {
        assert_eq!(Outcome::of(Some(Some("cat"))), Outcome::Ready("cat"));
        assert_eq!(Outcome::<&str>::of(Some(None)), Outcome::Broken);
        assert_eq!(Outcome::<&str>::of(None), Outcome::Missing);
    }

    #[test]
    fn a_picture_that_did_not_come_is_asked_for_again() {
        let mut retries = Retries::default();
        assert!(retries.may_load(&"avatar", 0));
        retries.not_loaded("avatar", 0);
        assert!(retries.is_missing(&"avatar"));
        assert!(!retries.may_load(&"avatar", FIRST_WAIT_MS - 1));
        assert_eq!(retries.next_ms(FIRST_WAIT_MS - 1), Some(1));
        assert_eq!(retries.take_due(FIRST_WAIT_MS), ["avatar"]);
        assert!(retries.may_load(&"avatar", FIRST_WAIT_MS));
        retries.arrived(&"avatar");
        assert!(!retries.is_missing(&"avatar"));
    }

    #[test]
    fn the_wait_grows_up_to_a_limit() {
        let waits: Vec<u64> = (1..=8).map(|failures| wait_ms(failures) / 1000).collect();
        assert_eq!(waits, [10, 20, 40, 80, 160, 320, 600, 600]);
        assert_eq!(wait_ms(u32::MAX), LONGEST_WAIT_MS);
    }

    #[test]
    fn a_hundred_failures_are_not_a_hundred_requests() {
        let mut retries = Retries::default();
        for avatar in 0..100 {
            retries.not_loaded(avatar, 0);
        }
        let asked = |retries: &mut Retries<i32>| {
            let ask = |avatar: &i32| retries.may_load(avatar, FIRST_WAIT_MS);
            (0..100).filter(ask).collect::<Vec<_>>()
        };
        assert_eq!(asked(&mut retries), [0, 1, 2, 3]);
        // The others wait until one of them is done.
        assert_eq!(retries.next_ms(FIRST_WAIT_MS), None);
        assert!(retries.take_due(FIRST_WAIT_MS).is_empty());
        retries.arrived(&2);
        assert_eq!(retries.next_ms(FIRST_WAIT_MS), Some(0));
        assert_eq!(retries.take_due(FIRST_WAIT_MS).len(), 96);
    }

    #[test]
    fn nothing_waits_once_the_connection_is_back() {
        let mut retries = Retries::default();
        for _ in 0..6 {
            retries.not_loaded("avatar", 0);
        }
        assert!(!retries.may_load(&"avatar", FIRST_WAIT_MS));
        retries.start_over(FIRST_WAIT_MS);
        assert_eq!(retries.next_ms(FIRST_WAIT_MS), Some(0));
        assert!(retries.may_load(&"avatar", FIRST_WAIT_MS));
        // If it fails again, the wait is a short one.
        retries.not_loaded("avatar", FIRST_WAIT_MS);
        assert!(retries.may_load(&"avatar", 2 * FIRST_WAIT_MS));
    }

    #[test]
    fn requests_of_the_lost_connection_hold_nobody_up() {
        let mut retries = Retries::default();
        for avatar in 0..10 {
            retries.not_loaded(avatar, 0);
        }
        let ask = |retries: &mut Retries<i32>, avatars: std::ops::Range<i32>| {
            avatars
                .filter(|avatar| retries.may_load(avatar, FIRST_WAIT_MS))
                .count()
        };
        assert_eq!(ask(&mut retries, 0..10), 4);
        assert_eq!(ask(&mut retries, 4..10), 0);
        retries.start_over(FIRST_WAIT_MS);
        assert_eq!(ask(&mut retries, 4..10), 4);
    }

    #[test]
    fn nobody_is_woken_for_a_picture_that_is_not_shown() {
        let mut retries = Retries::default();
        retries.not_loaded("avatar", 0);
        assert_eq!(retries.next_ms(0), None);
        assert!(retries.take_due(FIRST_WAIT_MS).is_empty());
    }
}
