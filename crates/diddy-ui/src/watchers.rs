//! Redrawing only the views that show something that keeps changing: the
//! position of a playing voice message, the frames of a video, the clock of a
//! music bot's card.
//!
//! `cx.refresh_windows()` renders every view again, also the cached ones (the
//! timeline, the sidebar), so using it for each frame of a video costs a full
//! window per frame. Instead the element that shows such a thing notes the
//! view it is painted in ([`note`], [`watch`]), and what drives it redraws
//! those views ([`redraw`]). Drawing them notes them again; a view that no
//! longer shows it does not, and is left alone from then on.

use std::collections::HashMap;
use std::hash::Hash;

use gpui::prelude::*;
use gpui::{App, EntityId, Global, IntoElement, Window, canvas};

/// What changes while it is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Watched {
    /// The audio file or voice message that plays.
    Track,
    /// The frames of the video that plays, and its position.
    Video,
    /// The position and state of the video that plays, for what draws them
    /// without its frames.
    VideoState,
    /// The position of music bots' cards.
    CardClock,
    /// How far the files being saved are.
    Saves,
}

/// Which views (`V`) drew each thing since it last changed.
struct Watchers<K, V> {
    views: HashMap<K, Vec<V>>,
}

impl<K, V> Default for Watchers<K, V> {
    fn default() -> Self {
        Self {
            views: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, V: PartialEq> Watchers<K, V> {
    fn note(&mut self, what: K, view: V) {
        let views = self.views.entry(what).or_default();
        if !views.contains(&view) {
            views.push(view);
        }
    }

    fn take(&mut self, what: &K) -> Vec<V> {
        self.views.remove(what).unwrap_or_default()
    }
}

impl Global for Watchers<Watched, EntityId> {}

/// Notes that the view being painted shows `what`. Call while painting.
pub fn note(what: Watched, window: &Window, cx: &mut App) {
    let view = window.current_view();
    cx.default_global::<Watchers<Watched, EntityId>>()
        .note(what, view);
}

/// An invisible element that [`note`]s the view it is in.
pub fn watch(what: Watched) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, (), window, cx| note(what, window, cx),
    )
    .absolute()
    .size_0()
}

/// Redraws the views that show `what`. A view that is not drawn right away
/// (its window is hidden) stays due, so it is not lost.
pub fn redraw(what: Watched, cx: &mut App) {
    let views = cx
        .default_global::<Watchers<Watched, EntityId>>()
        .take(&what);
    for view in views {
        cx.notify(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_is_redrawn_until_it_no_longer_shows_the_thing() {
        let mut watchers = Watchers::<Watched, u32>::default();
        watchers.note(Watched::Video, 1);
        watchers.note(Watched::Video, 2);
        watchers.note(Watched::Video, 1);
        watchers.note(Watched::Track, 3);
        assert_eq!(watchers.take(&Watched::Video), [1, 2]);
        // Only the first one was drawn with the video again.
        watchers.note(Watched::Video, 1);
        assert_eq!(watchers.take(&Watched::Video), [1]);
        assert!(watchers.take(&Watched::Video).is_empty());
        assert_eq!(watchers.take(&Watched::Track), [3]);
    }
}
