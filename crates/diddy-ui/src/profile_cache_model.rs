//! Which profiles stay cached, and which are asked for.
//!
//! Rows ask in every render. Dropping a profile that is on screen and asking
//! for it again must therefore come to an end: its answer redraws the window,
//! and if more are on screen than the cache holds, each answer would drop
//! another one of them, for ever.

use std::collections::HashMap;

use diddy_core::profile::PROFILE_TTL;
use web_time::{Duration, Instant};

use crate::recency::Recency;

/// Whoever asks for a profile this soon after it was dropped is showing it.
/// The redraw that follows a drop comes at once.
const SHOWN_WITHIN: Duration = Duration::from_secs(10);

/// The bookkeeping of the cache; the profiles themselves are with the caller.
///
/// Cached at most: `limit`, plus those the caller keeps, plus those found to
/// be shown (dropped and asked for within [`SHOWN_WITHIN`]) in the last
/// [`PROFILE_TTL`].
#[cfg_attr(test, derive(Clone))]
pub struct ProfileCache {
    limit: usize,
    cached: Recency<String>,
    asked: HashMap<String, Instant>,
    dropped: HashMap<String, Instant>,
    /// Shown while the cache is full: these stay until the time runs out.
    shown: HashMap<String, Instant>,
}

fn within(at: Instant, now: Instant, span: Duration) -> bool {
    now.duration_since(at) < span
}

impl ProfileCache {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            cached: Recency::default(),
            asked: HashMap::new(),
            dropped: HashMap::new(),
            shown: HashMap::new(),
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.limit);
    }

    /// Notes that `user_id` is shown. True if it has to be asked for.
    pub fn wants(&mut self, user_id: &str, now: Instant) -> bool {
        self.cached.touch(user_id);
        if self
            .asked
            .get(user_id)
            .is_some_and(|at| within(*at, now, PROFILE_TTL))
        {
            return false;
        }
        if self
            .dropped
            .remove(user_id)
            .is_some_and(|at| within(at, now, SHOWN_WITHIN))
        {
            self.shown.insert(user_id.to_owned(), now);
        }
        if self.asked.len() >= self.limit * 2 {
            self.asked.retain(|_, at| within(*at, now, PROFILE_TTL));
        }
        self.asked.insert(user_id.to_owned(), now);
        true
    }

    /// Takes in the answer for `user_id` and returns the profiles to drop.
    /// `kept` ones stay and do not count towards the limit.
    pub fn answered(
        &mut self,
        user_id: &str,
        now: Instant,
        kept: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        self.cached.insert(user_id.to_owned());
        if self.cached.len() <= self.limit {
            return Vec::new();
        }
        self.shown.retain(|_, at| within(*at, now, PROFILE_TTL));
        let shown = &self.shown;
        let victims = self
            .cached
            .evict(self.limit, |id| kept(id) || shown.contains_key(id));
        if self.dropped.len() >= self.limit * 2 {
            self.dropped.retain(|_, at| within(*at, now, SHOWN_WITHIN));
        }
        for victim in &victims {
            self.asked.remove(victim);
            self.dropped.insert(victim.clone(), now);
        }
        victims
    }
}

/// In an order of its own, so that the spec can tell states apart.
#[cfg(test)]
impl std::fmt::Debug for ProfileCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sorted = |map: &HashMap<String, Instant>| {
            map.iter()
                .map(|(id, at)| (id.clone(), *at))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        f.debug_struct("ProfileCache")
            .field("cached", &self.cached.oldest_first())
            .field("asked", &sorted(&self.asked))
            .field("dropped", &sorted(&self.dropped))
            .field("shown", &sorted(&self.shown))
            .finish()
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws `rows` and answers what that asked for, until nothing is asked
    /// any more. Returns the number of requests.
    fn draw(cache: &mut ProfileCache, rows: &[String], now: Instant, partners: usize) -> usize {
        let mut requests = 0;
        for _ in 0..10 {
            let asked: Vec<&String> = rows.iter().filter(|id| cache.wants(id, now)).collect();
            if asked.is_empty() {
                return requests;
            }
            requests += asked.len();
            for id in asked {
                cache.answered(id, now, |id| {
                    id.strip_prefix("partner")
                        .is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n < partners))
                });
            }
        }
        panic!("still asking after 10 frames, {requests} requests");
    }

    fn users(prefix: &str, count: usize) -> Vec<String> {
        (0..count).map(|i| format!("{prefix}{i}")).collect()
    }

    #[test]
    fn those_kept_do_not_use_up_the_limit() {
        let mut cache = ProfileCache::new(512);
        let now = Instant::now();
        draw(&mut cache, &users("partner", 600), now, 600);
        assert_eq!(draw(&mut cache, &users("talker", 12), now, 600), 12);
        assert_eq!(cache.cached.len(), 612);
    }

    #[test]
    fn more_on_screen_than_the_limit_comes_to_rest() {
        let mut cache = ProfileCache::new(4);
        let now = Instant::now();
        let rows = users("user", 20);
        assert!(draw(&mut cache, &rows, now, 0) <= 40);
        assert_eq!(cache.cached.len(), 20);
    }

    #[test]
    fn scrolled_past_profiles_are_dropped() {
        let mut cache = ProfileCache::new(4);
        let start = Instant::now();
        for (i, id) in users("user", 100).iter().enumerate() {
            draw(&mut cache, std::slice::from_ref(id), start, 0);
            assert_eq!(cache.cached.len(), (i + 1).min(4));
        }
        // Back to the first one later: asked again, but not held on to.
        draw(&mut cache, &users("user", 1), start + SHOWN_WITHIN, 0);
        assert!(cache.shown.is_empty());
        assert_eq!(cache.cached.len(), 4);
    }

    #[test]
    fn those_once_shown_are_dropped_again_later() {
        let mut cache = ProfileCache::new(4);
        let start = Instant::now();
        draw(&mut cache, &users("user", 20), start, 0);
        draw(&mut cache, &users("other", 1), start + PROFILE_TTL, 0);
        assert_eq!(cache.cached.len(), 4);
    }
}
