//! A picture that fills the screen of a phone, under a finger: aside it goes on to the next one,
//! down it is put away. Whichever way the finger takes first is the way of the whole touch.

use gpui::TouchPhase;
use web_time::Instant;

use super::glide::{Glide, SCREEN, Speed};

/// Faster than this, in pixels per second, it goes where it was thrown.
const THROWN: f32 = 500.;

/// Let go of further than these shares of the screen it goes on as well.
const FAR_ASIDE: f32 = 0.4;
const FAR_DOWN: f32 = 0.18;

/// How much it gives way where there is no picture to come.
const STUBBORN: f32 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flicked {
    Next,
    Previous,
    PutAway,
}

/// Which pictures there are beside this one.
#[derive(Clone, Copy, Debug, Default)]
pub struct Beside {
    pub previous: bool,
    pub next: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Aside,
    Down,
}

#[derive(Clone, Debug)]
pub struct Flick {
    /// Where it is, as shares of the screen's width and height.
    aside: Glide,
    down: Glide,
    size: (f32, f32),
    /// What comes without a finger is momentum.
    held: bool,
    way: Option<Way>,
    /// How far the finger took it, in pixels.
    moved: f32,
    speed: Speed,
    /// What happens once it is off the screen.
    ends: Option<Flicked>,
}

/// Where the picture is in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub aside: f32,
    pub down: f32,
    /// The next frame looks different.
    pub moving: bool,
}

impl Default for Flick {
    fn default() -> Self {
        Self {
            aside: Glide::new(0., SCREEN),
            down: Glide::new(0., SCREEN),
            size: (1., 1.),
            held: false,
            way: None,
            moved: 0.,
            speed: Speed::default(),
            ends: None,
        }
    }
}

impl Flick {
    pub fn set_size(&mut self, size: (f32, f32)) {
        self.size = (size.0.max(1.), size.1.max(1.));
    }

    /// The finger went by `delta`.
    pub fn step(&mut self, phase: TouchPhase, delta: (f32, f32), beside: Beside, now: Instant) {
        match phase {
            TouchPhase::Started => {
                self.held = true;
                self.way = None;
                self.moved = 0.;
                self.speed = Speed::default();
                self.follow(delta, beside, now);
            }
            TouchPhase::Moved => self.follow(delta, beside, now),
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.held = false;
                let Some(way) = self.way.take() else {
                    return;
                };
                let speed = match phase {
                    TouchPhase::Ended => self.speed.at_release(now),
                    _ => 0.,
                };
                let lets_go = phase == TouchPhase::Ended;
                match way {
                    Way::Aside => {
                        let at = self.shown(way, beside);
                        let ends = aside_ends(at, speed, beside).filter(|_| lets_go);
                        self.aside
                            .throw(at, speed / self.size.0, ends.map_or(0., outside));
                        self.ends = ends;
                    }
                    Way::Down => {
                        let at = self.shown(way, beside);
                        let away = lets_go && (speed > THROWN || (at > FAR_DOWN && speed >= 0.));
                        let goal = if away { 1. } else { 0. };
                        self.down.throw(at, speed / self.size.1, goal);
                        self.ends = away.then_some(Flicked::PutAway);
                    }
                }
            }
        }
    }

    fn follow(&mut self, (x, y): (f32, f32), beside: Beside, now: Instant) {
        // One on its way out is not caught again, and momentum moves nothing.
        if !self.held || self.ends.is_some() || (x == 0. && y == 0.) {
            return;
        }
        let way = match self.way {
            Some(way) => way,
            None => {
                // One that is still gliding is caught where it is.
                let (way, at) = if x.abs() > y.abs() {
                    (Way::Aside, self.aside.at() * self.size.0)
                } else {
                    (Way::Down, self.down.at() * self.size.1)
                };
                self.moved = at;
                self.way = Some(way);
                way
            }
        };
        self.moved += match way {
            Way::Aside => x,
            Way::Down => y,
        };
        self.speed.track(self.moved, now);
        match way {
            Way::Aside => self.aside.put(self.shown(way, beside)),
            Way::Down => self.down.put(self.shown(way, beside)),
        }
    }

    /// Where the finger has taken it, as a share of the screen.
    fn shown(&self, way: Way, beside: Beside) -> f32 {
        match way {
            Way::Aside => {
                let there = if self.moved > 0. {
                    beside.previous
                } else {
                    beside.next
                };
                let give = if there { 1. } else { STUBBORN };
                self.moved * give / self.size.0
            }
            // Upwards nothing waits.
            Way::Down => self.moved.max(self.moved * STUBBORN) / self.size.1,
        }
    }

    /// Whether the picture is on its way out.
    pub fn is_leaving(&self) -> bool {
        self.ends.is_some()
    }

    pub fn frame(&mut self, now: Instant, still: bool) -> Place {
        if still {
            self.aside.put(self.aside.goal());
            self.down.put(self.down.goal());
        }
        let moving = self.aside.frame(now) | self.down.frame(now);
        Place {
            aside: self.aside.at(),
            down: self.down.at(),
            moving: moving && !self.held,
        }
    }

    /// What it was flicked to, once it is off the screen. Says so once; the next picture then
    /// comes from the other side.
    pub fn take(&mut self) -> Option<Flicked> {
        let ends = self.ends?;
        if self.aside.is_moving() || self.down.is_moving() {
            return None;
        }
        self.ends = None;
        if ends != Flicked::PutAway {
            self.aside.throw(-outside(ends), 0., 0.);
        }
        Some(ends)
    }
}

/// Where a picture goes that makes room for another one.
fn outside(ends: Flicked) -> f32 {
    match ends {
        Flicked::Next => -1.,
        Flicked::Previous => 1.,
        Flicked::PutAway => 0.,
    }
}

/// What lifting the finger does with a picture that is `at` and goes on with `speed`.
fn aside_ends(at: f32, speed: f32, beside: Beside) -> Option<Flicked> {
    let on = |to: f32| {
        // Thrown back it stays, however far it was.
        let thrown = speed * to > THROWN && at * to > 0.;
        thrown || (at * to > FAR_ASIDE && speed * to > -THROWN)
    };
    if beside.next && on(-1.) {
        Some(Flicked::Next)
    } else if beside.previous && on(1.) {
        Some(Flicked::Previous)
    } else {
        None
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const BOTH: Beside = Beside {
        previous: true,
        next: true,
    };

    /// A finger that goes by `by` in ten steps of 10 ms, and whether it rests before it lifts.
    fn flicked(by: (f32, f32), rests: bool, beside: Beside) -> Flick {
        let mut flick = Flick::default();
        flick.set_size((400., 800.));
        let mut now = Instant::now();
        flick.step(TouchPhase::Started, (0., 0.), beside, now);
        for _ in 0..10 {
            now += Duration::from_millis(10);
            let step = (by.0 / 10., by.1 / 10.);
            flick.step(TouchPhase::Moved, step, beside, now);
        }
        if rests {
            now += Duration::from_millis(200);
        }
        flick.step(TouchPhase::Ended, (0., 0.), beside, now);
        flick
    }

    fn ends(mut flick: Flick) -> Option<Flicked> {
        flick.frame(Instant::now(), true);
        flick.take()
    }

    #[test]
    fn a_throw_or_a_long_way_aside_shows_the_picture_there() {
        assert_eq!(ends(flicked((-90., 5.), false, BOTH)), Some(Flicked::Next));
        assert_eq!(
            ends(flicked((90., 5.), false, BOTH)),
            Some(Flicked::Previous)
        );
        assert_eq!(ends(flicked((-180., 5.), true, BOTH)), Some(Flicked::Next));
        assert_eq!(ends(flicked((-90., 5.), true, BOTH)), None);
    }

    #[test]
    fn at_the_last_picture_it_gives_way_a_little_and_comes_back() {
        let last = Beside {
            next: false,
            ..BOTH
        };
        let flick = flicked((-200., 0.), false, last);
        assert_eq!(flick.aside.at(), -200. * STUBBORN / 400.);
        assert_eq!(flick.aside.goal(), 0.);
        assert_eq!(ends(flick), None);
    }

    #[test]
    fn down_it_is_put_away_and_up_it_stays() {
        assert_eq!(
            ends(flicked((5., 200.), true, BOTH)),
            Some(Flicked::PutAway)
        );
        assert_eq!(
            ends(flicked((5., 90.), false, BOTH)),
            Some(Flicked::PutAway)
        );
        assert_eq!(ends(flicked((5., 90.), true, BOTH)), None);
        assert_eq!(ends(flicked((5., -300.), false, BOTH)), None);
    }

    #[test]
    fn the_first_step_decides_the_way() {
        let mut flick = Flick::default();
        flick.set_size((400., 800.));
        let now = Instant::now();
        flick.step(TouchPhase::Started, (0., 0.), BOTH, now);
        flick.step(TouchPhase::Moved, (-10., 2.), BOTH, now);
        flick.step(TouchPhase::Moved, (0., 300.), BOTH, now);
        let place = flick.frame(now, false);
        assert_eq!((place.aside, place.down), (-10. / 400., 0.));
    }

    #[test]
    fn the_next_picture_comes_from_the_other_side() {
        let mut flick = flicked((-180., 0.), true, BOTH);
        flick.frame(Instant::now(), true);
        assert_eq!(flick.take(), Some(Flicked::Next));
        let place = flick.frame(Instant::now(), false);
        assert_eq!(place.aside, 1.);
        assert!(place.moving);
        assert_eq!(flick.take(), None);
    }

    #[test]
    fn momentum_moves_nothing() {
        let mut flick = flicked((-20., 0.), true, BOTH);
        flick.step(TouchPhase::Moved, (-300., 0.), BOTH, Instant::now());
        assert_eq!(ends(flick), None);
    }
}
