//! The screens of a phone that lie over its lists, one on the other: a room, a page, the members
//! of a room. The topmost slides in from the right and out again, by itself or under the finger
//! that swipes back. What is left stays open until it has slid out, so there is something to
//! see; if the user opens something else in the meantime, that stays.

use web_time::Instant;

use super::glide::{Glide, SCREEN, Speed};

/// A way back that is under way, to hand in once it is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaving(u64);

#[derive(Clone, Debug)]
struct Finger {
    /// How far it has swiped back, from 0 to 1.
    progress: f32,
    speed: Speed,
}

/// How the topmost screen lies over what is under it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// From 0, out of sight, to 1, covering everything.
    pub openness: f32,
    /// The next frame looks different.
    pub moving: bool,
    /// The topmost has slid out: hand this to [`Nav::is_over`] and close it.
    pub left: Option<Leaving>,
}

#[derive(Clone, Debug)]
pub struct Nav {
    /// What is open over the lists, the topmost last.
    shown: Vec<String>,
    leaving: Option<Leaving>,
    /// Counts the ways back.
    turn: u64,
    finger: Option<Finger>,
    slide: Glide,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            shown: Vec::new(),
            leaving: None,
            turn: 0,
            finger: None,
            slide: Glide::new(1., SCREEN),
        }
    }
}

impl Nav {
    /// Takes over what the app has open now.
    pub fn sync(&mut self, shown: Vec<String>) {
        if self.shown == shown {
            return;
        }
        let pushed = shown.len() > self.shown.len() && shown.starts_with(&self.shown);
        let popped = self.shown.starts_with(&shown);
        if pushed {
            self.slide.throw(0., 0., 1.);
        } else if popped {
            // What was under it is in its place already.
            self.slide.put(1.);
        } else {
            // Another one in its place, perhaps while the old one slid out.
            self.slide.go(1.);
        }
        self.leaving = None;
        self.finger = None;
        self.shown = shown;
    }

    /// Starts to slide out the topmost. It is still open until [`Self::frame`] says it is over.
    pub fn leave(&mut self, now: Instant) -> Option<Leaving> {
        if self.shown.is_empty() || self.leaving.is_some() {
            return None;
        }
        match self.finger.take() {
            Some(finger) => self.slide.throw(
                1. - finger.progress,
                -finger.speed.at_release(now).max(0.),
                0.,
            ),
            None => self.slide.go(0.),
        }
        self.turn += 1;
        self.leaving = Some(Leaving(self.turn));
        self.leaving
    }

    /// The user opened something, perhaps what is just sliding out: that stays then.
    pub fn reopen(&mut self) {
        if self.leaving.take().is_some() {
            self.slide.go(1.);
        }
    }

    /// Whether the topmost is on its way out.
    pub fn is_leaving(&self) -> bool {
        self.leaving.is_some()
    }

    /// How many of `open` screens stay: the one that slides out is gone already.
    #[cfg(any(target_family = "wasm", test))]
    pub fn staying(&self, open: usize) -> usize {
        if self.is_leaving() {
            open.min(self.shown.len().saturating_sub(1))
        } else {
            open
        }
    }

    /// Whether what `leaving` is about is still to be closed.
    pub fn is_over(&self, leaving: Leaving) -> bool {
        self.leaving == Some(leaving)
    }

    pub fn swipe(&mut self, progress: f32, now: Instant) {
        if self.shown.is_empty() || self.leaving.is_some() {
            return;
        }
        let progress = progress.clamp(0., 1.);
        let finger = self.finger.get_or_insert_with(|| Finger {
            progress,
            speed: Speed::default(),
        });
        finger.progress = progress;
        finger.speed.track(progress, now);
    }

    /// The finger was lifted without going back.
    pub fn stay(&mut self, now: Instant) {
        if let Some(finger) = self.finger.take() {
            self.slide
                .throw(1. - finger.progress, -finger.speed.at_release(now), 1.);
        }
    }

    /// Moves on to the frame drawn `now`; with `still` everything is in its place at once.
    pub fn frame(&mut self, now: Instant, still: bool) -> Frame {
        if let Some(finger) = &self.finger {
            return Frame {
                openness: 1. - finger.progress,
                moving: false,
                left: None,
            };
        }
        if still {
            self.slide.put(self.slide.goal());
        }
        let moving = self.slide.frame(now);
        Frame {
            openness: self.slide.at().clamp(0., 1.),
            moving,
            left: self.leaving.filter(|_| !moving),
        }
    }

    /// Where the topmost comes to rest.
    #[cfg(test)]
    fn rests_at(&self) -> f32 {
        self.slide.goal()
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    fn open(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// Draws frames until nothing moves.
    fn settle(nav: &mut Nav, now: &mut Instant) -> Frame {
        for _ in 0..200 {
            let frame = nav.frame(*now, false);
            if !frame.moving {
                return frame;
            }
            *now += FRAME;
        }
        panic!("it never comes to rest");
    }

    #[test]
    fn a_screen_that_slides_out_stays_no_more() {
        let now = Instant::now();
        let mut nav = Nav::default();
        nav.sync(open(&["room", "members"]));
        assert_eq!(nav.staying(2), 2);
        nav.leave(now);
        assert_eq!(nav.staying(2), 1);
        // Closed already, before the slide has heard of it.
        assert_eq!(nav.staying(1), 1);
    }

    #[test]
    fn a_room_slides_in_and_out() {
        let mut now = Instant::now();
        let mut nav = Nav::default();
        nav.sync(open(&["room"]));
        assert_eq!(nav.frame(now, false).openness, 0.);
        now += FRAME * 6;
        let started = nav.frame(now, false);
        assert!(started.moving && started.openness > 0. && started.openness < 0.5);
        assert_eq!(settle(&mut nav, &mut now).openness, 1.);

        let leaving = nav.leave(now).unwrap();
        assert_eq!(nav.frame(now, false).left, None);
        let end = settle(&mut nav, &mut now);
        assert_eq!((end.openness, end.left), (0., Some(leaving)));
        nav.sync(Vec::new());
        assert!(!nav.is_over(leaving));
    }

    #[test]
    fn what_lies_over_a_room_slides_as_well_and_the_room_is_in_place_after_it() {
        let mut now = Instant::now();
        let mut nav = Nav::default();
        nav.sync(open(&["room"]));
        settle(&mut nav, &mut now);
        nav.sync(open(&["room", "members"]));
        assert_eq!(nav.frame(now, false).openness, 0.);
        settle(&mut nav, &mut now);
        nav.leave(now);
        settle(&mut nav, &mut now);
        nav.sync(open(&["room"]));
        let room = nav.frame(now, false);
        assert_eq!((room.openness, room.moving), (1., false));
    }

    #[test]
    fn a_swipe_follows_the_finger_and_goes_on_from_there() {
        let mut now = Instant::now();
        let mut nav = Nav::default();
        nav.sync(open(&["room"]));
        settle(&mut nav, &mut now);
        for step in 1..=4u8 {
            now += FRAME;
            nav.swipe(f32::from(step) / 10., now);
        }
        assert_eq!(nav.frame(now, false).openness, 0.6);
        nav.stay(now);
        assert!((nav.frame(now, false).openness - 0.6).abs() < 1e-6);
        assert_eq!(settle(&mut nav, &mut now).openness, 1.);

        nav.swipe(0.7, now);
        nav.leave(now);
        assert!((nav.frame(now, false).openness - 0.3).abs() < 1e-6);
        assert_eq!(settle(&mut nav, &mut now).openness, 0.);
    }

    #[test]
    fn another_room_in_place_of_one_does_not_slide() {
        let mut now = Instant::now();
        let mut nav = Nav::default();
        nav.sync(open(&["room"]));
        settle(&mut nav, &mut now);
        nav.sync(open(&["other"]));
        let frame = nav.frame(now, false);
        assert_eq!((frame.openness, frame.moving), (1., false));
    }

    #[test]
    fn reduced_motion_shows_the_end_at_once() {
        let now = Instant::now();
        let mut nav = Nav::default();
        nav.sync(open(&["room"]));
        assert_eq!(nav.frame(now, true).openness, 1.);
        let leaving = nav.leave(now);
        let frame = nav.frame(now, true);
        assert_eq!((frame.openness, frame.left), (0., leaving));
    }
}
