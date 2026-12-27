//! When the views with moving pictures are drawn again.
//!
//! Every picture has a pace of its own, and one that turns has its whole view drawn: nine avatars
//! with nine paces draw their list more often than any of them moves. A small picture can come a
//! little late without anybody seeing it, so each says from when until when it can be drawn. One
//! timer serves all views and rings as late as the most urgent picture allows: whatever else is
//! due by then turns in the same draw, and no fewer draws would do.

use std::collections::HashMap;
use std::hash::Hash;

/// From when until when a picture is to be drawn again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    from_ms: u64,
    until_ms: u64,
}

/// What the pictures `K` in the views `V` wait for.
#[derive(Clone, Debug)]
pub struct Wakes<V, K> {
    views: HashMap<V, HashMap<K, Span>>,
    /// When the timer that counts rings. Those it has replaced are not stopped.
    timer: Option<u64>,
}

impl<V, K> Default for Wakes<V, K> {
    fn default() -> Self {
        Self {
            views: HashMap::new(),
            timer: None,
        }
    }
}

impl<V: Copy + Eq + Hash, K: Eq + Hash> Wakes<V, K> {
    /// `picture` in `view` wants to be drawn at `from_ms`, or up to `slack_ms` later. It has just
    /// been drawn: what it asked for before no longer counts. When a timer has to be set for, if
    /// one has.
    pub fn ask(&mut self, view: V, picture: K, from_ms: u64, slack_ms: u64) -> Option<u64> {
        let until_ms = from_ms + slack_ms;
        let span = Span { from_ms, until_ms };
        self.views.entry(view).or_default().insert(picture, span);
        self.timer_by(until_ms)
    }

    /// As [`Self::ask`], after a timer has rung: for those who still wait.
    pub fn next_timer(&mut self) -> Option<u64> {
        let latest = self.latest()?;
        self.timer_by(latest)
    }

    fn timer_by(&mut self, latest: u64) -> Option<u64> {
        if self.timer.is_some_and(|at| at <= latest) {
            return None;
        }
        self.timer = Some(latest);
        Some(latest)
    }

    /// When the most urgent picture has to be drawn.
    fn latest(&self) -> Option<u64> {
        let spans = self.views.values().flat_map(HashMap::values);
        spans.map(|span| span.until_ms).min()
    }

    /// The timer that was set for `at` rings. The views to draw again, which then ask anew.
    pub fn ring(&mut self, at: u64, now_ms: u64) -> Vec<V> {
        if self.timer != Some(at) {
            return Vec::new();
        }
        self.timer = None;
        // Whoever was in a hurry has been drawn for another reason since.
        if self.latest().is_none_or(|latest| latest > now_ms) {
            return Vec::new();
        }
        let due = |spans: &HashMap<K, Span>| spans.values().any(|span| span.from_ms <= now_ms);
        let views: Vec<V> = (self.views.iter())
            .filter(|(_, spans)| due(spans))
            .map(|(view, _)| *view)
            .collect();
        for view in &views {
            self.views.remove(view);
        }
        views
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::film_model::Film;

    #[test]
    fn what_is_due_by_then_turns_in_the_same_draw() {
        let mut wakes = Wakes::default();
        assert_eq!(wakes.ask("messages", "a", 100, 20), Some(120));
        // It rings by then anyway.
        assert_eq!(wakes.ask("messages", "b", 110, 20), None);
        assert_eq!(wakes.ask("members", "a", 115, 20), None);
        assert_eq!(wakes.ask("rooms", "c", 121, 0), None);
        let mut views = wakes.ring(120, 120);
        views.sort_unstable();
        assert_eq!(views, ["members", "messages"]);
        assert_eq!(wakes.next_timer(), Some(121));
        assert_eq!(wakes.ring(121, 122), ["rooms"]);
        assert_eq!(wakes.next_timer(), None);
    }

    #[test]
    fn a_picture_in_a_hurry_does_not_wait_for_the_others() {
        let mut wakes = Wakes::default();
        assert_eq!(wakes.ask(1, "slow", 500, 20), Some(520));
        assert_eq!(wakes.ask(2, "fast", 30, 0), Some(30));
        assert_eq!(wakes.ring(30, 31), [2]);
        assert_eq!(wakes.next_timer(), Some(520));
        // The first timer for it was not stopped, and only one of the two counts.
        assert_eq!(wakes.ring(520, 520), [1]);
        assert_eq!(wakes.ring(520, 520), [0; 0]);
    }

    #[test]
    fn a_view_that_was_drawn_meanwhile_is_not_drawn_again_for_the_same() {
        let mut wakes = Wakes::default();
        assert_eq!(wakes.ask(1, "a", 100, 20), Some(120));
        // Drawn at 105 for a new message.
        assert_eq!(wakes.ask(1, "a", 200, 20), None);
        assert_eq!(wakes.ring(120, 120), [0; 0]);
        assert_eq!(wakes.next_timer(), Some(220));
    }

    /// Draws in ten seconds of pictures with these paces, on a screen of nearly 60 Hz, and how
    /// many frames the one that fell behind most has lost.
    fn play(paces: &[u32]) -> (u64, u64) {
        const END_MS: u64 = 10_000;
        const SCREEN_MS: u64 = 17;
        let mut films: Vec<_> = paces.iter().map(|pace| Film::new(0, *pace, 0)).collect();
        let mut wakes = Wakes::default();
        let (mut now, mut draws) = (0, 0);
        while now < END_MS {
            draws += 1;
            let mut timer = None;
            for (ix, (film, pace)) in films.iter_mut().zip(paces).enumerate() {
                let turn = film.play(now);
                if turn.ask {
                    let next = film.shown() + 1;
                    film.arrived(next, *pace, now);
                }
                let wait = turn.wake_ms.expect("a frame is there");
                timer = wakes.ask((), ix, now + wait, film.slack_ms()).or(timer);
            }
            while let Some(at) = timer {
                now = now.max(at);
                timer = match wakes.ring(at, now)[..] {
                    [] => wakes.next_timer(),
                    _ => None,
                };
            }
            // When the screen shows its next picture.
            now = (now / SCREEN_MS + 1) * SCREEN_MS;
        }
        let lost = |(film, pace): (&Film<u64>, &u32)| {
            let frames = END_MS / u64::from(*pace);
            frames.abs_diff(*film.shown())
        };
        let most = films.iter().zip(paces).map(lost).max();
        (draws, most.unwrap_or(0))
    }

    #[test]
    fn many_paces_draw_hardly_more_often_than_the_fastest() {
        for (paces, most) in [
            (&[40][..], 251),
            (&[100, 100, 100], 101),
            (&[100, 70], 170),
            (&[120, 110, 100, 90, 80, 70], 240),
            (&[120, 110, 100, 90, 80, 70, 50, 40], 270),
            (&[120, 110, 100, 90, 80, 70, 50, 40, 30], 350),
        ] {
            let (draws, lost) = play(paces);
            assert!(draws <= most, "{paces:?}: {draws} draws");
            // None of them falls behind.
            assert!(lost <= 2, "{paces:?}: {lost} frames lost");
        }
    }
}
