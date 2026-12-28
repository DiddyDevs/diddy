//! Diddy patch: textures of images that were just removed, for the next image of the same size. A
//! video removes one with every frame and needs another one like it.

use std::time::{Duration, Instant};

/// The frame that is shown and the next one take turns.
const MOST: usize = 2;
/// Of all together. A frame in 1440p has 14 MB.
const MOST_BYTES: usize = 32 << 20;
/// Then the memory goes back, also when nothing is drawn any more.
pub(crate) const KEPT_FOR: Duration = Duration::from_secs(1);

struct Spare<K, T> {
    kind: K,
    bytes: usize,
    freed: Instant,
    texture: T,
}

/// Textures of the kinds `K`, the oldest first.
pub(crate) struct Spares<K, T> {
    spares: Vec<Spare<K, T>>,
}

impl<K: PartialEq, T> Spares<K, T> {
    pub fn new() -> Self {
        Self { spares: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.spares.is_empty()
    }

    /// The one freed last, so that those nobody needs grow old.
    pub fn take(&mut self, kind: &K) -> Option<T> {
        let index = self.spares.iter().rposition(|spare| spare.kind == *kind)?;
        Some(self.spares.remove(index).texture)
    }

    /// Keeps `texture` if it is not too large, in place of older ones if need be. Whether any was
    /// dropped.
    pub fn keep(&mut self, kind: K, bytes: usize, texture: T, now: Instant) -> bool {
        if bytes > MOST_BYTES {
            return true;
        }
        let mut dropped = false;
        while self.spares.len() >= MOST || self.bytes() + bytes > MOST_BYTES {
            self.spares.remove(0);
            dropped = true;
        }
        self.spares.push(Spare {
            kind,
            bytes,
            freed: now,
            texture,
        });
        dropped
    }

    /// Whether any was dropped.
    pub fn drop_old(&mut self, now: Instant) -> bool {
        let before = self.spares.len();
        self.spares
            .retain(|spare| now.saturating_duration_since(spare.freed) < KEPT_FOR);
        self.spares.len() < before
    }

    /// Whether any was dropped.
    pub fn clear(&mut self) -> bool {
        let dropped = !self.is_empty();
        self.spares.clear();
        dropped
    }

    fn bytes(&self) -> usize {
        self.spares.iter().map(|spare| spare.bytes).sum()
    }
}
