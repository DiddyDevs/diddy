//! Who to redraw when something that was still loading arrives.
//!
//! `cx.refresh_windows()` renders every view again, also the ones GPUI would
//! otherwise reuse from the last frame (the timeline, the sidebar). So a
//! picture that arrives redraws only the views that asked for it while it was
//! loading, the way GPUI's own asset cache does. A caller that cannot name
//! its view still gets the whole window redrawn.

use std::collections::HashMap;
use std::hash::Hash;

use gpui::{App, EntityId};

/// The views waiting for each key, `V` being a view's id.
pub struct Waiting<K, V = EntityId> {
    keys: HashMap<K, Waiters<V>>,
}

struct Waiters<V> {
    views: Vec<V>,
    /// Someone asked without saying which view it draws in.
    anyone: bool,
}

/// What to redraw once a key arrived.
#[derive(Debug, PartialEq, Eq)]
pub enum Redraw<V = EntityId> {
    Views(Vec<V>),
    Windows,
    Nothing,
}

impl<K, V> Default for Waiting<K, V> {
    fn default() -> Self {
        Self {
            keys: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, V: Copy + PartialEq> Waiting<K, V> {
    /// Notes that `view` (or, with `None`, someone unknown) drew without
    /// `key` because it was still loading.
    pub fn wait(&mut self, key: K, view: Option<V>) {
        let waiters = self.keys.entry(key).or_insert_with(|| Waiters {
            views: Vec::new(),
            anyone: false,
        });
        match view {
            Some(view) if !waiters.views.contains(&view) => waiters.views.push(view),
            Some(_) => {}
            None => waiters.anyone = true,
        }
    }

    /// Who to redraw now that `key` arrived; forgets them.
    pub fn arrived(&mut self, key: &K) -> Redraw<V> {
        match self.keys.remove(key) {
            None => Redraw::Nothing,
            Some(waiters) if waiters.anyone => Redraw::Windows,
            Some(waiters) if waiters.views.is_empty() => Redraw::Nothing,
            Some(waiters) => Redraw::Views(waiters.views),
        }
    }
}

/// Carries out [`Waiting::arrived`].
pub fn redraw(redraw: Redraw, cx: &mut App) {
    match redraw {
        Redraw::Views(views) => {
            for view in views {
                cx.notify(view);
            }
        }
        Redraw::Windows => cx.refresh_windows(),
        Redraw::Nothing => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_views_that_asked_are_redrawn_once_each() {
        let mut waiting = Waiting::<&str, u32>::default();
        waiting.wait("avatar", Some(1));
        waiting.wait("avatar", Some(2));
        waiting.wait("avatar", Some(1));
        waiting.wait("picture", Some(3));
        assert_eq!(waiting.arrived(&"avatar"), Redraw::Views(vec![1, 2]));
        assert_eq!(waiting.arrived(&"picture"), Redraw::Views(vec![3]));
    }

    #[test]
    fn an_unknown_asker_redraws_the_windows() {
        let mut waiting = Waiting::<&str, u32>::default();
        waiting.wait("banner", Some(1));
        waiting.wait("banner", None);
        assert_eq!(waiting.arrived(&"banner"), Redraw::Windows);
    }

    #[test]
    fn an_arrival_is_redrawn_once() {
        let mut waiting = Waiting::<&str, u32>::default();
        assert_eq!(waiting.arrived(&"avatar"), Redraw::Nothing);
        waiting.wait("avatar", Some(1));
        assert_eq!(waiting.arrived(&"avatar"), Redraw::Views(vec![1]));
        assert_eq!(waiting.arrived(&"avatar"), Redraw::Nothing);
    }
}
