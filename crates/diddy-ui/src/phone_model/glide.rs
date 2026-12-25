//! How things on a phone move to their place: as if a spring without a bounce pulled them, like
//! the screens and sheets of the system. A finger can catch and throw them.
//!
//! The clock only runs from frame to frame. The first frame of a new screen is the slowest, since
//! everything on it is laid out for the first time; by the wall clock most of the way was over
//! before anything of it was seen.

use std::time::Duration;

use web_time::Instant;

/// How hard the spring of a screen or sheet pulls, per second: nine tenths of the way are done
/// after a fifth of a second and the rest within another.
pub const SCREEN: f32 = 20.;

/// A frame that took longer moves things no further than this, so that slow frames make the way
/// longer instead of cutting it short.
const LONGEST_STEP: Duration = Duration::from_millis(32);

/// Closer to the goal than this is there. Everything here counts in shares of the way.
const CLOSE: f32 = 0.002;

#[derive(Clone, Debug)]
pub struct Glide {
    at: f32,
    /// Per second.
    speed: f32,
    goal: f32,
    pull: f32,
    /// When the last frame was drawn; `None` before the first one of a movement.
    drawn: Option<Instant>,
}

impl Glide {
    pub fn new(at: f32, pull: f32) -> Self {
        Self {
            at,
            speed: 0.,
            goal: at,
            pull,
            drawn: None,
        }
    }

    pub fn at(&self) -> f32 {
        self.at
    }

    pub fn goal(&self) -> f32 {
        self.goal
    }

    /// Lets it glide to `goal` from where it is.
    pub fn go(&mut self, goal: f32) {
        if self.goal != goal {
            self.goal = goal;
            self.drawn = None;
        }
    }

    /// Lets go of it at `at` with `speed`.
    pub fn throw(&mut self, at: f32, speed: f32, goal: f32) {
        self.at = at;
        self.speed = speed;
        self.goal = goal;
        self.drawn = None;
    }

    /// [`throw`](Self::throw) with a spring that pulls that hard from now on.
    pub fn throw_with(&mut self, at: f32, speed: f32, goal: f32, pull: f32) {
        self.pull = pull;
        self.throw(at, speed, goal);
    }

    /// Puts it there at once.
    pub fn put(&mut self, at: f32) {
        self.throw(at, 0., at);
    }

    pub fn is_moving(&self) -> bool {
        self.at != self.goal || self.speed != 0.
    }

    /// Moves on to the frame drawn `now`. Whether it still moves after that.
    pub fn frame(&mut self, now: Instant) -> bool {
        if !self.is_moving() {
            return false;
        }
        let passed = match self.drawn.replace(now) {
            Some(before) => now.duration_since(before).min(LONGEST_STEP),
            None => Duration::ZERO,
        };
        (self.at, self.speed) = pulled(
            self.at - self.goal,
            self.speed,
            self.pull,
            passed.as_secs_f32(),
        );
        self.at += self.goal;
        if (self.at - self.goal).abs() < CLOSE && self.speed.abs() < CLOSE * self.pull {
            self.put(self.goal);
        }
        self.is_moving()
    }
}

/// How far from its goal and how fast something is `time` seconds after it was `away` from it
/// with `speed`: a spring damped just so much that it does not swing.
fn pulled(away: f32, speed: f32, pull: f32, time: f32) -> (f32, f32) {
    let push = speed + pull * away;
    let left = (-pull * time).exp();
    (
        (away + push * time) * left,
        (speed - pull * push * time) * left,
    )
}

/// How fast a finger moves: from its last positions, as it reports them unevenly.
#[derive(Clone, Copy, Debug, Default)]
pub struct Speed {
    last: Option<(f32, Instant)>,
    speed: f32,
}

impl Speed {
    /// The finger is `at` now.
    pub fn track(&mut self, at: f32, now: Instant) {
        if let Some((before, then)) = self.last {
            let passed = now.duration_since(then).as_secs_f32();
            if passed < 0.001 {
                return;
            }
            let speed = (at - before) / passed;
            self.speed = self.speed * 0.4 + speed * 0.6;
        }
        self.last = Some((at, now));
    }

    /// What it had when it was lifted. A finger that rested before that throws nothing.
    pub fn at_release(&self, now: Instant) -> f32 {
        let rested = self
            .last
            .is_none_or(|(_, then)| now.duration_since(then) > Duration::from_millis(60));
        if rested { 0. } else { self.speed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    #[test]
    fn a_slow_first_frame_takes_nothing_of_the_way() {
        let start = Instant::now();
        let mut glide = Glide::new(0., SCREEN);
        glide.go(1.);
        assert!(glide.frame(start));
        assert_eq!(glide.at(), 0.);
        // Laying out the new screen took a third of a second.
        glide.frame(start + Duration::from_millis(330));
        assert!(glide.at() < 0.2, "{}", glide.at());
    }

    #[test]
    fn it_arrives_within_half_a_second_and_never_passes_the_goal() {
        let mut now = Instant::now();
        let mut glide = Glide::new(0., SCREEN);
        glide.go(1.);
        let mut last = 0.;
        let mut frames = 0;
        while glide.frame(now) {
            assert!((last..=1.).contains(&glide.at()));
            last = glide.at();
            now += FRAME;
            frames += 1;
        }
        assert_eq!(glide.at(), 1.);
        assert!((18..31).contains(&frames), "{frames}");
        assert!(!glide.is_moving());
    }

    #[test]
    fn the_way_does_not_depend_on_how_often_it_is_drawn() {
        let start = Instant::now();
        let after = |step: Duration, count: u32| {
            let mut glide = Glide::new(0., SCREEN);
            glide.go(1.);
            for frame in 0..=count {
                glide.frame(start + step * frame);
            }
            glide.at()
        };
        let slow = after(Duration::from_millis(16), 10);
        let fast = after(Duration::from_millis(8), 20);
        assert!((slow - fast).abs() < 1e-4, "{slow} {fast}");
    }

    #[test]
    fn a_throw_goes_on_at_the_speed_of_the_finger() {
        let start = Instant::now();
        let mut thrown = Glide::new(1., SCREEN);
        thrown.throw(0.6, -4., 0.);
        let mut dropped = Glide::new(1., SCREEN);
        dropped.throw(0.6, 0., 0.);
        for glide in [&mut thrown, &mut dropped] {
            glide.frame(start);
            glide.frame(start + FRAME);
        }
        assert!(thrown.at() < dropped.at());
        assert!((0.45..0.56).contains(&thrown.at()), "{}", thrown.at());
    }

    #[test]
    fn a_finger_that_rested_throws_nothing() {
        let start = Instant::now();
        let mut speed = Speed::default();
        for step in 0..5u8 {
            speed.track(f32::from(step) * 10., start + FRAME * u32::from(step));
        }
        let lifted = start + FRAME * 5;
        assert!(speed.at_release(lifted) > 400.);
        assert_eq!(speed.at_release(lifted + Duration::from_millis(200)), 0.);
        assert_eq!(Speed::default().at_release(lifted), 0.);
    }
}
