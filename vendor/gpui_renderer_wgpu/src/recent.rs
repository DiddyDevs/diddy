//! Diddy patch: values that were used last, up to a size.

use std::collections::HashMap;

struct Entry<K, V> {
    key: K,
    value: V,
    size: usize,
}

struct Half<K, V> {
    /// By the hash of the key. Of two keys with the same hash only the last one stays.
    entries: HashMap<u64, Entry<K, V>>,
    size: usize,
}

impl<K, V> Default for Half<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            size: 0,
        }
    }
}

impl<K, V> Half<K, V> {
    fn has(&self, hash: u64, is_key: impl Fn(&K) -> bool) -> bool {
        let entry = self.entries.get(&hash);
        entry.is_some_and(|entry| is_key(&entry.key))
    }

    fn insert(&mut self, hash: u64, entry: Entry<K, V>) {
        self.size += entry.size;
        if let Some(replaced) = self.entries.insert(hash, entry) {
            self.size -= replaced.size;
        }
    }

    fn remove(&mut self, hash: u64) -> Option<Entry<K, V>> {
        let entry = self.entries.remove(&hash)?;
        self.size -= entry.size;
        Some(entry)
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.size = 0;
    }
}

/// Keeps what was used last. When the newer half is full, the older one goes, and with it all that
/// was not used since the last time: as good as an exact order here, and nothing to keep up to date.
pub(crate) struct Recent<K, V> {
    newer: Half<K, V>,
    older: Half<K, V>,
    /// Of each half, in whatever `insert` counts.
    limit: usize,
}

impl<K, V> Recent<K, V> {
    pub fn new(limit: usize) -> Self {
        Self {
            newer: Half::default(),
            older: Half::default(),
            limit,
        }
    }

    /// The value of the key with this `hash` that `is_key` knows for sure.
    pub fn get(&mut self, hash: u64, is_key: impl Fn(&K) -> bool) -> Option<&V> {
        if !self.newer.has(hash, &is_key) {
            if !self.older.has(hash, &is_key) {
                return None;
            }
            let entry = self.older.remove(hash)?;
            self.keep(hash, entry);
        }
        self.newer.entries.get(&hash).map(|entry| &entry.value)
    }

    pub fn insert(&mut self, hash: u64, key: K, value: V, size: usize) {
        if size <= self.limit {
            self.keep(hash, Entry { key, value, size });
        }
    }

    pub fn clear(&mut self) {
        self.newer.clear();
        self.older.clear();
    }

    fn keep(&mut self, hash: u64, entry: Entry<K, V>) {
        if self.newer.size + entry.size > self.limit {
            std::mem::swap(&mut self.newer, &mut self.older);
            self.newer.clear();
        }
        self.newer.insert(hash, entry);
    }
}
