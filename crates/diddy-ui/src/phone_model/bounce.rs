//! What a list of a phone does at its ends: pulled further it gives way, less and less, and goes
//! back when it is let go of. One that arrives there with a throw swings out a little.

use gpui::TouchPhase;
use web_time::Instant;

use super::glide::{Glide, SCREEN, Speed};

/// How much of the pull shows at first; the further it is out, the less.
const GIVE: f32 = 0.55;

/// How much of its speed a thrown list takes over its end.
const SWING: f32 = 0.35;

/// Less room than this, in pixels, is the end.
const END: f32 = 0.5;

#[derive(Clone, Debug)]
pub struct Bounce {
    /// How far the list is beside its place, as a share of its height.
    slide: Glide,
    height: f32,
    /// The last finger began on it: what comes now is about this list and not another one.
    ours: bool,
    held: bool,
    /// How far the finger went past the end, down or up, in pixels.
    pulled: f32,
    /// Of the finger, and of the momentum after it.
    speed: Speed,
    moved: f32,
    /// The momentum has reached the end and was used up.
    spent: bool,
}

/// How far the list can still scroll, towards its start and towards its end.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    pub up: f32,
    pub down: f32,
}

impl Default for Bounce {
    fn default() -> Self {
        Self {
            slide: Glide::new(0., SCREEN),
            height: 1.,
            ours: false,
            held: false,
            pulled: 0.,
            speed: Speed::default(),
            moved: 0.,
            spent: false,
        }
    }
}

impl Bounce {
    pub fn set_height(&mut self, height: f32) {
        self.height = height.max(1.);
    }

    /// The finger or its momentum went `down` by so many pixels. Whether that was taken, so that
    /// the list does not scroll.
    pub fn step(&mut self, phase: TouchPhase, down: f32, room: Room, now: Instant) -> bool {
        match phase {
            TouchPhase::Started => {
                self.ours = true;
                self.held = true;
                self.spent = false;
                self.speed = Speed::default();
                self.moved = 0.;
                // One that swings back is caught where it is.
                self.pulled = pulled(self.slide.at()) * self.height;
                self.follow(down, room, now)
            }
            _ if !self.ours => false,
            TouchPhase::Moved if self.held => self.follow(down, room, now),
            TouchPhase::Moved => self.coast(down, room, now),
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.held = false;
                let out = self.pulled != 0.;
                self.pulled = 0.;
                if out {
                    self.spent = true;
                    self.slide.throw(self.slide.at(), 0., 0.);
                }
                out
            }
        }
    }

    fn follow(&mut self, down: f32, room: Room, now: Instant) -> bool {
        self.moved += down;
        self.speed.track(self.moved, now);
        if self.pulled == 0. && !at_the_end(down, room) {
            return false;
        }
        let pulled = self.pulled + down;
        // Back in its place it scrolls again.
        self.pulled = if self.pulled * pulled < 0. {
            0.
        } else {
            pulled
        };
        self.slide.put(shown(self.pulled / self.height));
        true
    }

    fn coast(&mut self, down: f32, room: Room, now: Instant) -> bool {
        if self.spent {
            return true;
        }
        self.moved += down;
        self.speed.track(self.moved, now);
        if !at_the_end(down, room) {
            return false;
        }
        self.spent = true;
        let speed = self.speed.at_release(now) * SWING / self.height;
        self.slide.throw(0., speed, 0.);
        true
    }

    /// A finger began elsewhere.
    pub fn is_not_touched(&mut self) {
        self.ours = false;
    }

    /// How far beside its place it is in the frame drawn `now`, as a share of its height, and
    /// whether the next one looks different.
    pub fn frame(&mut self, now: Instant, still: bool) -> (f32, bool) {
        if self.held && self.pulled != 0. {
            return (self.slide.at(), false);
        }
        if still {
            self.slide.put(0.);
        }
        let moving = self.slide.frame(now);
        (self.slide.at(), moving)
    }
}

fn at_the_end(down: f32, room: Room) -> bool {
    (down > 0. && room.up <= END) || (down < 0. && room.down <= END)
}

/// How far a list shows that is pulled by a share of its height: never more than all of it.
fn shown(pulled: f32) -> f32 {
    pulled.signum() * (1. - 1. / (GIVE * pulled.abs() + 1.))
}

/// The pull that shows as `shown`.
fn pulled(shown: f32) -> f32 {
    let shown = shown.clamp(-0.9, 0.9);
    shown.signum() * (1. / (1. - shown.abs()) - 1.) / GIVE
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const TOP: Room = Room { up: 0., down: 900. };
    const MIDDLE: Room = Room { up: 50., down: 50. };

    fn list() -> Bounce {
        let mut bounce = Bounce::default();
        bounce.set_height(800.);
        bounce
    }

    #[test]
    fn a_list_scrolls_until_its_end() {
        let (mut list, now) = (list(), Instant::now());
        assert!(!list.step(TouchPhase::Started, 0., TOP, now));
        assert!(!list.step(TouchPhase::Moved, -30., TOP, now));
        assert!(!list.step(TouchPhase::Moved, 30., MIDDLE, now));
        assert!(list.step(TouchPhase::Moved, 30., TOP, now));
        assert_eq!(list.frame(now, false).0, shown(30. / 800.));
    }

    #[test]
    fn it_gives_way_less_and_less_and_never_all_the_way() {
        assert_eq!(shown(0.), 0.);
        assert!(shown(0.1) < 0.055 && shown(0.1) > 0.05);
        assert!(shown(0.2) < 2. * shown(0.1));
        assert!(shown(50.) < 1.);
        assert_eq!(shown(-0.3), -shown(0.3));
        for pull in [0.05, 0.4, -0.8] {
            assert!((pulled(shown(pull)) - pull).abs() < 0.001);
        }
    }

    #[test]
    fn pushed_back_into_place_it_scrolls_again() {
        let (mut list, now) = (list(), Instant::now());
        list.step(TouchPhase::Started, 0., TOP, now);
        assert!(list.step(TouchPhase::Moved, 40., TOP, now));
        assert!(list.step(TouchPhase::Moved, -60., TOP, now));
        assert_eq!(list.frame(now, false).0, 0.);
        assert!(!list.step(TouchPhase::Moved, -10., TOP, now));
    }

    #[test]
    fn let_go_of_it_goes_back() {
        let (mut list, now) = (list(), Instant::now());
        list.step(TouchPhase::Started, 0., TOP, now);
        list.step(TouchPhase::Moved, 200., TOP, now);
        assert!(list.step(TouchPhase::Ended, 0., TOP, now));
        let (at, moving) = list.frame(now, false);
        assert!(at > 0. && moving);
        // What the momentum would do now is over.
        assert!(list.step(TouchPhase::Moved, 90., TOP, now));
        assert_eq!(list.frame(now, true), (0., false));
    }

    #[test]
    fn the_momentum_of_another_list_is_not_for_this_one() {
        let (mut list, now) = (list(), Instant::now());
        list.step(TouchPhase::Started, 0., MIDDLE, now);
        list.step(TouchPhase::Ended, 0., MIDDLE, now);
        list.is_not_touched();
        assert!(!list.step(TouchPhase::Moved, 90., TOP, now));
        assert_eq!(list.frame(now, false), (0., false));
    }

    #[test]
    fn a_throw_swings_out_and_back() {
        let (mut list, mut now) = (list(), Instant::now());
        list.step(TouchPhase::Started, 0., MIDDLE, now);
        for _ in 0..5 {
            now += Duration::from_millis(16);
            list.step(TouchPhase::Moved, 30., MIDDLE, now);
        }
        list.step(TouchPhase::Ended, 0., MIDDLE, now);
        now += Duration::from_millis(16);
        assert!(!list.step(TouchPhase::Moved, 28., MIDDLE, now));
        now += Duration::from_millis(16);
        assert!(list.step(TouchPhase::Moved, 27., TOP, now));
        let mut furthest: f32 = 0.;
        for _ in 0..120 {
            now += Duration::from_millis(16);
            furthest = furthest.max(list.frame(now, false).0);
        }
        assert!(furthest > 0.005 && furthest < 0.1, "{furthest}");
        assert_eq!(list.frame(now, false), (0., false));
    }
}
