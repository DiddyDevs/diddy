//! One pixel budget for inline pictures and animation frames. A visible
//! working set may exceed it: evicting visible GIFs makes them continuously
//! reload each other. Trim again as soon as those rows scroll out of view.
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;

use diddy_core::{FetchFormat, MediaSourceRef, PreviewImage};
use gpui::{App, Context, EntityId, Global};

/// Room for the pictures of the last few rooms, so that going back to one
/// shows them at once instead of reading and decoding them again.
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 200;

pub type Source = (MediaSourceRef, FetchFormat);

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Preview(Source),
    Animation(Source),
    LinkPicture(PreviewImage),
}

struct Budget<K, V> {
    ready: VecDeque<(K, usize)>,
    bytes: usize,
    visible: HashMap<V, HashSet<K>>,
}

impl<K, V> Default for Budget<K, V> {
    fn default() -> Self {
        Self {
            ready: VecDeque::new(),
            bytes: 0,
            visible: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, V: Eq + Hash> Budget<K, V> {
    fn draw(&mut self, key: K, view: Option<V>) {
        if let Some(i) = self.ready.iter().position(|(k, _)| k == &key) {
            let item = self.ready.remove(i).expect("index exists");
            self.ready.push_back(item);
        }
        if let Some(keys) = view.and_then(|v| self.visible.get_mut(&v)) {
            keys.insert(key);
        }
    }

    fn insert(&mut self, key: K, bytes: usize) {
        self.bytes += bytes;
        self.ready.push_back((key, bytes));
    }

    fn over_budget(&self) -> bool {
        self.bytes > MAX_BYTES || self.ready.len() > MAX_ENTRIES
    }

    fn in_use(&self, key: &K) -> bool {
        self.visible.values().any(|keys| keys.contains(key))
    }

    fn scrolled_past(&self, key: &K, view: Option<V>) -> bool {
        view.is_some_and(|id| self.visible.contains_key(&id)) && !self.in_use(key)
    }

    fn leave_room(&mut self, view: V) -> Vec<K> {
        if let Some(keys) = self.visible.get_mut(&view) {
            keys.clear();
        }
        self.trim()
    }

    fn trim(&mut self) -> Vec<K> {
        let mut removed = Vec::new();
        while self.over_budget() {
            let Some(i) = self.ready.iter().position(|(key, _)| !self.in_use(key)) else {
                break;
            };
            let (key, bytes) = self.ready.remove(i).expect("index exists");
            self.bytes -= bytes;
            removed.push(key);
        }
        removed
    }
}

type Media = Budget<Key, EntityId>;
impl Global for Media {}

/// Each list render replaces just that view's visible keys, including
/// pending requests. Wait for layout to visit its rows before trimming.
pub fn begin<V: 'static>(cx: &mut Context<V>) {
    let view = cx.entity_id();
    let budget = cx.default_global::<Media>();
    let first = !budget.visible.contains_key(&view);
    budget.visible.entry(view).or_default().clear();
    if budget.over_budget() {
        cx.defer(trim);
    }
    if first {
        cx.on_release(move |_, cx| {
            cx.default_global::<Media>().visible.remove(&view);
            trim(cx);
        })
        .detach();
    }
}

pub fn draw(key: Key, view: Option<EntityId>, cx: &mut App) {
    cx.default_global::<Media>().draw(key, view);
}

/// A request may have spent its entire lifetime off screen by the time
/// the download and a decoder are ready. Other views can still need it.
pub fn scrolled_past(key: &Key, view: Option<EntityId>, cx: &mut App) -> bool {
    cx.default_global::<Media>().scrolled_past(key, view)
}

pub fn ready(key: Key, bytes: usize, cx: &mut App) {
    cx.default_global::<Media>().insert(key, bytes);
    trim(cx);
}

/// The timeline entity survives a room switch and may not render again
/// (e.g. on the welcome page): nothing of the old room is visible any more.
/// Its pictures stay while there is room for them, for when it is opened
/// again.
pub fn leave_room<V: 'static>(cx: &mut Context<V>) {
    let view = cx.entity_id();
    let removed = cx.default_global::<Media>().leave_room(view);
    release(removed, cx);
}

fn trim(cx: &mut App) {
    let removed = cx.default_global::<Media>().trim();
    release(removed, cx);
}

fn release(removed: Vec<Key>, cx: &mut App) {
    for key in removed {
        match key {
            Key::Preview(source) => crate::media_cache::evict_preview(source, cx),
            Key::Animation(source) => crate::animations::evict(source, cx),
            Key::LinkPicture(image) => crate::link_cache::evict_picture(&image, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_a_long_mixed_history_only_keeps_a_working_set() {
        let mut budget = Budget::<usize, usize>::default();
        for row in 0..400 {
            budget.visible.entry(0).or_default().clear();
            budget.draw(row, Some(0));
            let size = if row % 3 == 0 {
                MAX_BYTES
            } else {
                800 * 600 * 4
            };
            budget.insert(row, size);
            assert!(!budget.trim().contains(&row));
            assert!(budget.bytes <= MAX_BYTES);
        }
        assert!(budget.ready.len() < 20);
    }

    #[test]
    fn visible_rows_in_two_views_survive_late_downloads_and_scroll_away() {
        let mut budget = Budget::default();
        for view in 0..2 {
            budget.visible.entry(view).or_default();
            budget.draw(view, Some(view));
            budget.insert(view, MAX_BYTES);
        }
        budget.insert(2, 1024);
        assert_eq!(budget.trim(), [2]);
        budget.visible.remove(&1);
        assert_eq!(budget.trim(), [1]);
        assert_eq!(budget.bytes, MAX_BYTES);
    }

    #[test]
    fn skip_queued_decodes_only_after_every_view_has_scrolled_past() {
        let mut budget = Budget::default();
        for view in [1, 2] {
            budget.visible.entry(view).or_default();
            budget.draw("gif", Some(view));
        }
        budget.visible.get_mut(&1).unwrap().clear();
        assert!(!budget.scrolled_past(&"gif", Some(1)));
        budget.visible.remove(&2);
        assert!(budget.scrolled_past(&"gif", Some(1)));
        assert!(!budget.scrolled_past(&"gif", None));
        assert!(!budget.scrolled_past(&"gif", Some(3)));
    }

    #[test]
    fn a_room_left_keeps_its_pictures_until_others_need_the_space() {
        let mut budget = Budget::default();
        for view in [1, 2] {
            budget.visible.entry(view).or_default();
            budget.draw("shared", Some(view));
        }
        budget.draw("chat", Some(1));
        budget.insert("chat", MAX_BYTES / 2);
        budget.insert("shared", MAX_BYTES / 2);
        assert!(budget.leave_room(1).is_empty());
        assert!(budget.scrolled_past(&"chat", Some(1)));
        // The next room's pictures push it out, not the open thread's.
        budget.draw("next", Some(1));
        budget.insert("next", MAX_BYTES / 4);
        assert_eq!(budget.trim(), ["chat"]);
        budget.insert("bigger", MAX_BYTES / 2);
        assert_eq!(budget.leave_room(2), ["shared"]);
    }

    #[test]
    fn hits_keep_small_pictures_recent() {
        let mut budget = Budget::<usize, usize>::default();
        for key in 0..=MAX_ENTRIES {
            budget.insert(key, 1);
        }
        budget.draw(0, None);
        assert_eq!(budget.trim(), [1]);
    }
}
