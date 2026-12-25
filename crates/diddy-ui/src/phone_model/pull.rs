//! A sheet under a finger: pulled down it follows and closes when it was thrown or is far
//! enough down, else it goes back up. What is on it scrolls first.

use gpui::TouchPhase;
use web_time::Instant;

use super::glide::{Glide, SCREEN, Speed};

/// Faster than this, in pixels per second, it is thrown away.
const THROWN: f32 = 700.;

/// Let go of below this share of its height it closes.
const FAR: f32 = 0.35;

/// How much a sheet that has to be answered gives way to a pull.
const STUBBORN: f32 = 0.15;

#[derive(Clone, Debug)]
pub struct Pull {
    /// How far down it is, as a share of its height.
    slide: Glide,
    height: f32,
    /// A finger is on the sheet; what comes without one is momentum.
    held: bool,
    /// The finger moves the sheet and not what is on it. In pixels.
    pulled: Option<f32>,
    speed: Speed,
    closing: bool,
    /// It has slid out and its owner was told.
    closed: bool,
}

/// One step of a finger, or of the momentum after it.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub phase: TouchPhase,
    /// How far down, in pixels.
    pub down: f32,
    /// What is on the sheet cannot scroll further towards its start.
    pub at_start: bool,
    /// The sheet may be closed this way.
    pub closes: bool,
}

impl Default for Pull {
    /// Out of sight and on its way up.
    fn default() -> Self {
        let mut slide = Glide::new(1., SCREEN);
        slide.go(0.);
        Self {
            slide,
            height: 1.,
            held: false,
            pulled: None,
            speed: Speed::default(),
            closing: false,
            closed: false,
        }
    }
}

impl Pull {
    pub fn set_height(&mut self, height: f32) {
        self.height = height.max(1.);
    }

    /// Whether the sheet took the step, so that nothing on it scrolls.
    pub fn step(&mut self, step: Step, now: Instant) -> bool {
        match step.phase {
            TouchPhase::Started => {
                self.held = true;
                self.speed = Speed::default();
                self.pulled = None;
                self.move_by(step, now)
            }
            TouchPhase::Moved if self.held => self.move_by(step, now),
            // Momentum: of the pull, or of what scrolls.
            TouchPhase::Moved => self.slide.at() > 0.,
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.held = false;
                let Some(pulled) = self.pulled.take() else {
                    return false;
                };
                let at = pulled / self.height;
                let speed = self.speed.at_release(now);
                let close = step.closes
                    && step.phase == TouchPhase::Ended
                    && (speed > THROWN || (at > FAR && speed > -THROWN));
                self.slide
                    .throw(at, speed / self.height, if close { 1. } else { 0. });
                self.closing |= close;
                true
            }
        }
    }

    fn move_by(&mut self, step: Step, now: Instant) -> bool {
        if self.is_closing() {
            return true;
        }
        let pulled = match self.pulled {
            Some(pulled) => pulled,
            None if step.down > 0. && step.at_start => self.slide.at() * self.height,
            None => return false,
        };
        let give = if step.closes { 1. } else { STUBBORN };
        let pulled = pulled + step.down * give;
        if pulled <= 0. {
            // Up again: from here on what is on the sheet scrolls.
            self.pulled = None;
            self.slide.put(0.);
            return true;
        }
        self.pulled = Some(pulled);
        self.speed.track(pulled, now);
        true
    }

    /// Whether the finger that scrolls began on it, or something of that is still under way.
    pub fn is_touched(&self) -> bool {
        self.held || self.pulled.is_some() || self.slide.at() > 0.
    }

    /// Lets it slide out, for a button that closes it.
    pub fn close(&mut self) {
        self.pulled = None;
        if !self.closing {
            self.closing = true;
            self.slide.go(1.);
        }
    }

    pub fn is_closing(&self) -> bool {
        self.closing
    }

    /// How far down it is in the frame drawn `now`, as a share of its height, and whether the
    /// next one looks different.
    pub fn frame(&mut self, now: Instant, still: bool) -> (f32, bool) {
        if let Some(pulled) = self.pulled {
            return ((pulled / self.height).min(1.), false);
        }
        if still {
            self.slide.put(self.slide.goal());
        }
        let moving = self.slide.frame(now);
        (self.slide.at().clamp(0., 1.), moving)
    }

    /// Whether it has slid out by now and has to be closed. Says so once.
    pub fn take_closed(&mut self) -> bool {
        let over = self.closing && self.pulled.is_none() && !self.slide.is_moving();
        over && !std::mem::replace(&mut self.closed, true)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    fn step(phase: TouchPhase, down: f32) -> Step {
        Step {
            phase,
            down,
            at_start: true,
            closes: true,
        }
    }

    /// A sheet of 400 pixels that has come up.
    fn sheet(now: &mut Instant) -> Pull {
        let mut pull = Pull::default();
        pull.set_height(400.);
        settle(&mut pull, now);
        pull
    }

    fn settle(pull: &mut Pull, now: &mut Instant) -> f32 {
        for _ in 0..200 {
            let (at, moving) = pull.frame(*now, false);
            if !moving {
                return at;
            }
            *now += FRAME;
        }
        panic!("it never comes to rest");
    }

    fn drag(pull: &mut Pull, now: &mut Instant, steps: &[f32]) {
        pull.step(step(TouchPhase::Started, 0.), *now);
        for down in steps {
            *now += FRAME;
            pull.step(step(TouchPhase::Moved, *down), *now);
        }
    }

    #[test]
    fn it_comes_up_from_the_edge() {
        let mut now = Instant::now();
        let mut pull = Pull::default();
        assert_eq!(pull.frame(now, false).0, 1.);
        assert_eq!(settle(&mut pull, &mut now), 0.);
        assert!(!pull.take_closed());
    }

    #[test]
    fn a_short_slow_pull_lets_it_go_back() {
        let mut now = Instant::now();
        let mut pull = sheet(&mut now);
        drag(&mut pull, &mut now, &[20., 20., 20.]);
        assert!((pull.frame(now, false).0 - 0.15).abs() < 1e-4);
        now += Duration::from_millis(200);
        pull.step(step(TouchPhase::Ended, 0.), now);
        assert_eq!(settle(&mut pull, &mut now), 0.);
        assert!(!pull.take_closed());
    }

    #[test]
    fn a_long_pull_or_a_throw_closes_it_once() {
        for steps in [&[60., 60., 60.][..], &[25., 25.][..]] {
            let mut now = Instant::now();
            let mut pull = sheet(&mut now);
            drag(&mut pull, &mut now, steps);
            pull.step(step(TouchPhase::Ended, 0.), now);
            assert!(!pull.take_closed());
            assert_eq!(settle(&mut pull, &mut now), 1.);
            assert!(pull.take_closed());
            assert!(!pull.take_closed());
        }
    }

    #[test]
    fn what_is_on_it_scrolls_until_its_start() {
        let mut now = Instant::now();
        let mut pull = sheet(&mut now);
        let within = Step {
            at_start: false,
            ..step(TouchPhase::Moved, 30.)
        };
        pull.step(step(TouchPhase::Started, 0.), now);
        assert!(!pull.step(within, now));
        assert!(pull.step(step(TouchPhase::Moved, 30.), now));
        // Up past where it began: the rest is for what is on it.
        assert!(pull.step(step(TouchPhase::Moved, -50.), now));
        assert!(!pull.step(step(TouchPhase::Moved, -10.), now));
    }

    #[test]
    fn one_that_has_to_be_answered_only_gives_way_a_little() {
        let mut now = Instant::now();
        let mut pull = sheet(&mut now);
        let stubborn = |phase, down| Step {
            closes: false,
            ..step(phase, down)
        };
        pull.step(stubborn(TouchPhase::Started, 0.), now);
        for _ in 0..10 {
            now += FRAME;
            pull.step(stubborn(TouchPhase::Moved, 60.), now);
        }
        assert!(pull.frame(now, false).0 < 0.25);
        pull.step(stubborn(TouchPhase::Ended, 0.), now);
        assert_eq!(settle(&mut pull, &mut now), 0.);
        assert!(!pull.take_closed());
    }
}
