//! A message that a finger drags to the left is answered: the row follows with growing
//! resistance, past the threshold one feels a tick, and letting go there starts the reply.
//! Letting go before springs back. The measures are those of the previous client
//! (`ios/Diddy/UI/SwipeReplyMath.swift` there).
//!
//! GPUI locks a pan to one axis with its first movement, so a finger either scrolls or swipes,
//! and what it began as it stays.

use web_time::Instant;

use super::glide::{Glide, SCREEN};

/// Finger travel that arms the reply.
pub const THRESHOLD: f32 = 60.;

/// Dragged back this far below the threshold it disarms again, so that jitter does not tick
/// over and over.
pub const DISARM_MARGIN: f32 = 8.;

/// The row never moves further than this, however far the finger goes.
pub const MOST: f32 = 90.;

/// A finger that comes down this close to the left edge of the window is the system's swipe back.
pub const EDGE: f32 = 32.;

/// How far the finger went to the left of where it began; dragging back past that counts as
/// nothing.
fn distance(travel: f32) -> f32 {
    travel.max(0.)
}

/// How far aside the row is for a finger that went `travel` to the left: it follows with growing
/// resistance and approaches [`MOST`] without reaching it.
pub fn offset(travel: f32) -> f32 {
    MOST * (1. - (-distance(travel) / MOST).exp())
}

/// 0 at rest, 1 at the threshold and beyond: the reply arrow fades in and grows with it.
pub fn progress(travel: f32) -> f32 {
    (distance(travel) / THRESHOLD).min(1.)
}

/// Whether letting go now replies.
pub fn is_armed(travel: f32, was_armed: bool) -> bool {
    let needed = if was_armed {
        THRESHOLD - DISARM_MARGIN
    } else {
        THRESHOLD
    };
    distance(travel) >= needed
}

#[derive(Clone, Debug, Default)]
enum Finger {
    /// None that could swipe: it scrolls, or it began on something that is no message to answer.
    #[default]
    Elsewhere,
    /// Down on a message and not yet moved. `layers` is what lay over the screen then.
    Down { id: String, layers: u64 },
    Swiping {
        id: String,
        layers: u64,
        travel: f32,
        armed: bool,
    },
    /// The swipe is over. What still comes of its pan, such as momentum, is not for the list.
    Spent,
}

/// A row on its way back to its place.
#[derive(Clone, Debug)]
struct Back {
    id: String,
    /// In shares of [`MOST`].
    slide: Glide,
}

/// What a step of the finger did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// It is the swipe's: the list does not hear of it.
    pub taken: bool,
    /// It has just passed the threshold: one haptic tick.
    pub tick: bool,
    /// It was let go past the threshold: the message to answer.
    pub reply: Option<String>,
}

/// How a row looks in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    /// How far the row is to the left of its place.
    pub offset: f32,
    /// How far the reply arrow is there, from 0 to 1.
    pub progress: f32,
    /// Letting go now replies.
    pub armed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Swipe {
    finger: Finger,
    back: Option<Back>,
}

impl Swipe {
    /// A finger came down `from_left` of the window's edge, on the message `under` if it is one
    /// that can be answered there.
    pub fn start(&mut self, under: Option<String>, from_left: f32, layers: u64) {
        self.spring_back();
        self.finger = match under {
            Some(id) if from_left > EDGE => Finger::Down { id, layers },
            _ => Finger::Elsewhere,
        };
    }

    /// The finger went `(right, down)` further, or its momentum did.
    pub fn moved(&mut self, (right, down): (f32, f32), layers: u64) -> Step {
        let left = -right;
        let mut step = Step::default();
        match &mut self.finger {
            Finger::Elsewhere => {}
            Finger::Spent => step.taken = true,
            Finger::Down { id, layers } => {
                // Nothing moved yet, so nothing is decided.
                if left == 0. && down == 0. {
                    return step;
                }
                if left > down.abs() {
                    let armed = is_armed(left, false);
                    step.taken = true;
                    step.tick = armed;
                    self.finger = Finger::Swiping {
                        id: std::mem::take(id),
                        layers: *layers,
                        travel: left,
                        armed,
                    };
                    // One that springs back still is caught by the new one.
                    self.back = None;
                } else {
                    self.finger = Finger::Elsewhere;
                }
            }
            Finger::Swiping {
                layers: began,
                travel,
                armed,
                ..
            } => {
                step.taken = true;
                if *began != layers {
                    self.stop();
                } else {
                    *travel += left;
                    let now = is_armed(*travel, *armed);
                    step.tick = now && !*armed;
                    *armed = now;
                }
            }
        }
        step
    }

    /// The finger was lifted, `by` beyond where it was last. `may_reply` says whether the
    /// message can still be answered.
    pub fn lift(
        &mut self,
        by: (f32, f32),
        layers: u64,
        may_reply: impl FnOnce(&str) -> bool,
    ) -> Step {
        // What is left of the way counts, but is too late to be felt.
        let mut step = Step {
            tick: false,
            ..self.moved(by, layers)
        };
        match &self.finger {
            Finger::Swiping { id, armed, .. } => {
                step.reply = (*armed && may_reply(id)).then(|| id.clone());
                self.stop();
            }
            // It only stopped a glide, or tapped.
            Finger::Down { .. } => self.finger = Finger::Elsewhere,
            Finger::Elsewhere | Finger::Spent => {}
        }
        step
    }

    /// The system took the finger away: nothing is answered.
    pub fn cancel(&mut self) -> Step {
        let taken = matches!(self.finger, Finger::Swiping { .. } | Finger::Spent);
        self.stop();
        self.finger = Finger::Elsewhere;
        Step {
            taken,
            ..Step::default()
        }
    }

    /// Something else takes over, such as a second finger. The row springs back, and what the
    /// finger still does is not for anything else.
    pub fn stop(&mut self) {
        match &self.finger {
            Finger::Swiping { .. } => self.spring_back(),
            Finger::Down { .. } => self.finger = Finger::Elsewhere,
            Finger::Elsewhere | Finger::Spent => {}
        }
    }

    fn spring_back(&mut self) {
        if let Finger::Swiping { id, travel, .. } = &self.finger {
            let mut slide = Glide::new(offset(*travel) / MOST, SCREEN);
            slide.go(0.);
            self.back = Some(Back {
                id: id.clone(),
                slide,
            });
            self.finger = Finger::Spent;
        }
    }

    /// Moves on to the frame drawn `now`; with `still` the row is in its place at once. Whether
    /// the next frame looks different without the finger.
    pub fn frame(&mut self, now: Instant, still: bool) -> bool {
        let moving = self
            .back
            .as_mut()
            .is_some_and(|back| !still && back.slide.frame(now));
        if !moving {
            self.back = None;
        }
        moving
    }

    /// How the row of `id` looks, if it is out of its place or has the arrow beside it. With
    /// `still`, for less motion, the row stays where it is and only the arrow shows.
    pub fn pose(&self, id: &str, still: bool) -> Option<Pose> {
        let (offset, progress, armed) = match &self.finger {
            Finger::Swiping {
                id: of,
                travel,
                armed,
                ..
            } if of == id => (offset(*travel), progress(*travel), *armed),
            _ => {
                let back = self.back.as_ref().filter(|back| back.id == id)?;
                let at = back.slide.at().max(0.) * MOST;
                (at, (at / offset(THRESHOLD)).min(1.), false)
            }
        };
        (progress > 0.).then_some(Pose {
            offset: if still { 0. } else { offset },
            progress,
            armed,
        })
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    fn down_on(id: &str) -> Swipe {
        let mut swipe = Swipe::default();
        swipe.start(Some(id.to_owned()), 100., 0);
        swipe
    }

    fn drag(swipe: &mut Swipe, steps: &[f32]) -> u32 {
        steps
            .iter()
            .map(|left| u32::from(swipe.moved((-*left, 0.), 0).tick))
            .sum()
    }

    #[test]
    fn the_row_follows_with_resistance_and_stops_short_of_the_limit() {
        assert_eq!(offset(0.), 0.);
        assert_eq!(offset(-40.), 0., "a drag back past the start moves nothing");
        let mut before = 0.;
        for travel in (5..=600).step_by(5) {
            let travel = travel as f32;
            let at = offset(travel);
            assert!(at > before && at < travel && at < MOST, "{travel}: {at}");
            before = at;
        }
        assert!(offset(10.) > 9., "almost one to one at the start");
        assert!(offset(THRESHOLD) > 0.6 * THRESHOLD);
    }

    #[test]
    fn the_arrow_is_whole_at_the_threshold() {
        assert_eq!(progress(-1.), 0.);
        assert_eq!(progress(THRESHOLD / 2.), 0.5);
        assert_eq!(progress(THRESHOLD), 1.);
        assert_eq!(progress(500.), 1.);
    }

    #[test]
    fn it_arms_at_the_threshold_and_disarms_only_a_little_below() {
        assert!(!is_armed(THRESHOLD - 1., false));
        assert!(is_armed(THRESHOLD, false));
        assert!(is_armed(THRESHOLD - 3., true));
        assert!(!is_armed(THRESHOLD - DISARM_MARGIN - 1., true));
        assert!(!is_armed(-20., true));
    }

    #[test]
    fn a_long_swipe_ticks_once_and_replies() {
        let mut swipe = down_on("$a");
        assert_eq!(drag(&mut swipe, &[10., 20., 25., 6., -2., 4., 17., -5.]), 1);
        let step = swipe.lift((0., 0.), 0, |_| true);
        assert_eq!(step.reply.as_deref(), Some("$a"));
        assert!(step.taken);
    }

    #[test]
    fn a_short_swipe_springs_back_without_a_tick_or_a_reply() {
        let mut swipe = down_on("$a");
        assert_eq!(drag(&mut swipe, &[10., 20., 20.]), 0);
        assert_eq!(swipe.lift((0., 0.), 0, |_| true).reply, None);
        assert!(swipe.pose("$a", false).is_some(), "on its way back");
    }

    #[test]
    fn a_swipe_dragged_back_before_letting_go_does_not_reply() {
        let mut swipe = down_on("$a");
        assert_eq!(drag(&mut swipe, &[30., 40., -30., -20.]), 1);
        assert_eq!(swipe.lift((0., 0.), 0, |_| true).reply, None);
    }

    #[test]
    fn the_last_step_of_the_finger_counts() {
        let mut swipe = down_on("$a");
        drag(&mut swipe, &[50.]);
        let step = swipe.lift((-15., 0.), 0, |_| true);
        assert_eq!(step.reply.as_deref(), Some("$a"));
    }

    #[test]
    fn a_finger_that_scrolls_first_never_swipes() {
        for first in [(0., -12.), (0., 9.), (12., 0.), (-8., 8.)] {
            let mut swipe = down_on("$a");
            assert_eq!(swipe.moved(first, 0), Step::default(), "{first:?}");
            assert_eq!(swipe.moved((-80., 0.), 0), Step::default());
            assert_eq!(swipe.lift((0., 0.), 0, |_| true), Step::default());
            assert_eq!(swipe.pose("$a", false), None);
        }
    }

    #[test]
    fn a_finger_that_has_not_moved_has_not_decided() {
        let mut swipe = down_on("$a");
        assert_eq!(swipe.moved((0., 0.), 0), Step::default());
        assert!(swipe.moved((-12., 0.), 0).taken);
    }

    #[test]
    fn the_edge_of_the_screen_is_the_way_back() {
        let mut swipe = Swipe::default();
        swipe.start(Some("$a".into()), EDGE, 0);
        assert_eq!(swipe.moved((-80., 0.), 0), Step::default());
    }

    #[test]
    fn a_cancelled_touch_springs_back_without_replying() {
        let mut swipe = down_on("$a");
        drag(&mut swipe, &[80.]);
        assert!(swipe.cancel().taken);
        assert_eq!(swipe.lift((0., 0.), 0, |_| true).reply, None);
    }

    #[test]
    fn what_shows_up_over_the_screen_ends_the_swipe() {
        let mut swipe = down_on("$a");
        drag(&mut swipe, &[80.]);
        assert_eq!(swipe.lift((0., 0.), 1, |_| true).reply, None);
    }

    #[test]
    fn a_message_that_went_is_not_answered() {
        let mut swipe = down_on("$a");
        drag(&mut swipe, &[80.]);
        assert_eq!(swipe.lift((0., 0.), 0, |_| false).reply, None);
    }

    #[test]
    fn momentum_after_the_lift_stays_with_the_swipe() {
        let mut swipe = down_on("$a");
        drag(&mut swipe, &[80.]);
        swipe.lift((0., 0.), 0, |_| true);
        assert!(swipe.moved((-5., 0.), 0).taken);
        assert_eq!(
            swipe.lift((0., 0.), 0, |_| true),
            Step {
                taken: true,
                ..Step::default()
            }
        );
        swipe.start(None, 100., 0);
        assert!(!swipe.moved((0., -20.), 0).taken);
    }

    #[test]
    fn it_springs_back_to_its_place() {
        let mut now = Instant::now();
        let mut swipe = down_on("$a");
        drag(&mut swipe, &[80.]);
        let out = swipe.pose("$a", false).unwrap();
        assert!(out.armed && out.offset > 0.);
        assert_eq!(swipe.pose("$b", false), None);
        swipe.lift((0., 0.), 0, |_| true);
        let mut last = out.offset;
        let mut frames = 0;
        while swipe.frame(now, false) {
            let pose = swipe.pose("$a", false).unwrap();
            // To within what f32 loses on the way there and back.
            assert!(pose.offset <= last + 0.001 && !pose.armed);
            last = pose.offset;
            now += FRAME;
            frames += 1;
            assert!(frames < 100);
        }
        assert!(frames > 5);
        assert_eq!(swipe.pose("$a", false), None);
    }

    #[test]
    fn with_less_motion_the_row_stays_and_the_arrow_shows() {
        let mut swipe = down_on("$a");
        drag(&mut swipe, &[80.]);
        let pose = swipe.pose("$a", true).unwrap();
        assert_eq!((pose.offset, pose.progress, pose.armed), (0., 1., true));
        swipe.lift((0., 0.), 0, |_| true);
        assert!(!swipe.frame(Instant::now(), true));
        assert_eq!(swipe.pose("$a", true), None);
    }
}
