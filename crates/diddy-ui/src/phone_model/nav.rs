//! A room or page sliding in over the lists and out again: by itself, or under the finger that
//! swipes back. What is left stays open until it has slid out, so there is something to see; if
//! the user opens something else in the meantime, that stays.

use web_time::Instant;

use super::SLIDE;

/// A way back that is under way, to hand in once it is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaving(u64);

#[derive(Clone, Debug, Default)]
pub struct Nav {
    /// What is open over the lists.
    shown: Option<String>,
    leaving: Option<Leaving>,
    /// Counts the ways back.
    turn: u64,
    /// How far the finger has swiped back, from 0 to 1.
    finger: Option<f32>,
    /// The slide under way: how open it was at its start, and when that was.
    slide: Option<(f32, Instant)>,
}

impl Nav {
    /// Takes over what the app has open now.
    pub fn sync(&mut self, shown: Option<String>, now: Instant) {
        if self.shown == shown {
            return;
        }
        if self.shown.is_none() || shown.is_none() {
            self.slide = Some((self.openness(now), now));
        }
        self.leaving = None;
        self.finger.take();
        self.shown = shown;
    }

    /// Starts to slide out what is open. The caller waits for [`SLIDE`] and asks
    /// [`Self::is_over`].
    pub fn leave(&mut self, now: Instant) -> Option<Leaving> {
        if self.shown.is_none() || self.leaving.is_some() {
            return None;
        }
        self.slide = Some((self.openness(now), now));
        self.finger = None;
        self.turn += 1;
        self.leaving = Some(Leaving(self.turn));
        self.leaving
    }

    /// The user opened something, perhaps what is just sliding out: that stays then.
    pub fn reopen(&mut self, now: Instant) {
        let openness = self.openness(now);
        if self.leaving.take().is_some() {
            self.slide = Some((openness, now));
        }
    }

    /// Whether what `leaving` is about is still to be closed.
    pub fn is_over(&self, leaving: Leaving) -> bool {
        self.leaving == Some(leaving)
    }

    pub fn swipe(&mut self, progress: f32) {
        if self.shown.is_some() && self.leaving.is_none() {
            self.finger = Some(progress.clamp(0., 1.));
        }
    }

    /// The finger was lifted without going back.
    pub fn stay(&mut self, now: Instant) {
        if self.finger.is_some() {
            self.slide = Some((self.openness(now), now));
            self.finger = None;
        }
    }

    /// How far what is open covers the lists, from 0 to 1.
    pub fn openness(&self, now: Instant) -> f32 {
        if let Some(progress) = self.finger {
            return 1. - progress;
        }
        let end = if self.shown.is_some() && self.leaving.is_none() {
            1.
        } else {
            0.
        };
        let Some((start, since)) = self.slide else {
            return end;
        };
        let time = now.duration_since(since).as_secs_f32() / SLIDE.as_secs_f32();
        // Fast at first and slow at the end, as if thrown.
        let eased = 1. - (1. - time.min(1.)).powi(4);
        start + (end - start) * eased
    }

    /// Whether the next frame looks different.
    pub fn is_moving(&self, now: Instant) -> bool {
        self.finger.is_none()
            && self
                .slide
                .is_some_and(|(_, since)| now.duration_since(since) < SLIDE)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> Option<String> {
        Some("room".to_owned())
    }

    #[test]
    fn a_room_slides_in_and_out() {
        let start = Instant::now();
        let mut nav = Nav::default();
        assert_eq!(nav.openness(start), 0.);
        nav.sync(room(), start);
        assert_eq!(nav.openness(start), 0.);
        let half = nav.openness(start + SLIDE / 2);
        assert!((0.5..1.).contains(&half), "{half}");
        let there = start + SLIDE;
        assert_eq!(nav.openness(there), 1.);
        assert!(nav.is_moving(start) && !nav.is_moving(there));

        nav.leave(there);
        assert_eq!(nav.openness(there), 1.);
        assert_eq!(nav.openness(there + SLIDE), 0.);
    }

    #[test]
    fn a_swipe_follows_the_finger_and_goes_on_from_there() {
        let start = Instant::now();
        let mut nav = Nav::default();
        nav.sync(room(), start);
        let now = start + SLIDE;
        nav.swipe(0.4);
        assert_eq!(nav.openness(now), 0.6);
        nav.stay(now);
        assert_eq!(nav.openness(now), 0.6);
        assert_eq!(nav.openness(now + SLIDE), 1.);
        nav.swipe(0.7);
        nav.leave(now);
        assert!((nav.openness(now) - 0.3).abs() < 1e-6);
        assert_eq!(nav.openness(now + SLIDE), 0.);
    }

    #[test]
    fn another_room_in_place_of_one_does_not_slide() {
        let start = Instant::now();
        let mut nav = Nav::default();
        nav.sync(room(), start);
        nav.sync(Some("other".to_owned()), start + SLIDE);
        assert_eq!(nav.openness(start + SLIDE), 1.);
    }
}
