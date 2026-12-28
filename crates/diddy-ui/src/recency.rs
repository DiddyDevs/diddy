//! Which entries of a bounded cache were used last.
//!
//! Rows ask for their picture or profile in every render, so noting a use must
//! not depend on how much is cached: it is one hash lookup and no allocation.
//! Only making room, which happens once per new entry past the limit, looks at
//! all entries.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;

/// When each key was last used, in uses rather than time.
#[cfg_attr(test, derive(Clone))]
pub struct Recency<K> {
    clock: u64,
    used: HashMap<K, u64>,
}

impl<K> Default for Recency<K> {
    fn default() -> Self {
        Self {
            clock: 0,
            used: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash> Recency<K> {
    /// Notes a use of `key`, if it is known.
    pub fn touch<Q>(&mut self, key: &Q)
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.clock += 1;
        if let Some(at) = self.used.get_mut(key) {
            *at = self.clock;
        }
    }

    /// Adds `key`, or notes a use of it.
    pub fn insert(&mut self, key: K) {
        self.clock += 1;
        self.used.insert(key, self.clock);
    }

    pub fn len(&self) -> usize {
        self.used.len()
    }

    pub fn clear(&mut self) {
        self.used.clear();
    }

    /// The keys, the least recently used first.
    #[cfg(test)]
    pub fn oldest_first(&self) -> Vec<&K> {
        let mut keys: Vec<(&K, &u64)> = self.used.iter().collect();
        keys.sort_unstable_by_key(|(_, at)| **at);
        keys.into_iter().map(|(key, _)| key).collect()
    }

    /// Forgets the least recently used keys until `limit` are left beside the
    /// `kept` ones, and returns them. Those kept do not count: if they alone
    /// reached the limit, every other key would go at once.
    pub fn evict(&mut self, limit: usize, kept: impl Fn(&K) -> bool) -> Vec<K> {
        let mut evicted = Vec::new();
        if self.used.len() <= limit {
            return evicted;
        }
        let mut stamps: Vec<u64> = self
            .used
            .iter()
            .filter(|(key, _)| !kept(key))
            .map(|(_, at)| *at)
            .collect();
        if stamps.len() <= limit {
            return evicted;
        }
        let excess = stamps.len() - limit;
        let (_, newest_to_go, _) = stamps.select_nth_unstable(excess - 1);
        // Stamps are unique, so this takes exactly the oldest ones.
        evicted.extend(
            self.used
                .extract_if(|key, at| *at <= *newest_to_go && !kept(key))
                .map(|(key, _)| key),
        );
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(keys: &[&str]) -> Recency<String> {
        let mut recency = Recency::default();
        for key in keys {
            recency.insert((*key).to_owned());
        }
        recency
    }

    #[test]
    fn the_least_recently_used_go_first() {
        let mut recency = filled(&["a", "b", "c", "d"]);
        recency.touch("a");
        let mut evicted = recency.evict(2, |_| false);
        evicted.sort_unstable();
        assert_eq!(evicted, ["b", "c"]);
        assert_eq!(recency.len(), 2);
        assert!(recency.evict(2, |_| false).is_empty());
    }

    #[test]
    fn kept_keys_stay_and_do_not_count() {
        let mut recency = filled(&["me", "partner", "stranger", "other"]);
        let kept = |key: &String| key == "me" || key == "partner";
        assert!(recency.evict(2, kept).is_empty());
        assert_eq!(recency.evict(1, kept), ["stranger"]);
        assert!(recency.evict(1, |_| true).is_empty());
        assert_eq!(recency.oldest_first(), ["me", "partner", "other"]);
    }

    #[test]
    fn a_use_of_an_unknown_key_adds_nothing() {
        let mut recency = filled(&["a"]);
        recency.touch("b");
        assert_eq!(recency.len(), 1);
        recency.insert("a".to_owned());
        assert_eq!(recency.len(), 1);
    }
}
