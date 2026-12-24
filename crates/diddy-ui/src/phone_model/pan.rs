//! The rest of a pan belongs to what was on top when it began. A finger that flicks a viewer or a
//! sheet away leaves momentum behind, which would otherwise scroll what lay under it.

use gpui::TouchPhase;

/// GPUI ends a pan when the finger lifts, sends the momentum as further moves and ends it again.
/// So a pan is only forgotten when the next one starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pan {
    /// The layers when the finger began.
    began: Option<u64>,
}

impl Pan {
    /// Whether the event goes on to what is on the screen. `layers` grows whenever something is
    /// laid over the screen or goes away.
    pub fn step(&mut self, phase: TouchPhase, layers: u64) -> bool {
        match phase {
            TouchPhase::Started => {
                self.began = Some(layers);
                true
            }
            TouchPhase::Moved => self.began == Some(layers),
            // Whoever followed the finger must hear that it is over; it hardly moves any more.
            TouchPhase::Ended | TouchPhase::Cancelled => true,
        }
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn momentum_after_the_lift_arrives() {
        let mut pan = Pan::default();
        for phase in [
            TouchPhase::Started,
            TouchPhase::Moved,
            TouchPhase::Ended,
            TouchPhase::Moved,
            TouchPhase::Ended,
        ] {
            assert!(pan.step(phase, 3));
        }
    }

    #[test]
    fn what_is_left_of_a_pan_does_not_reach_what_shows_up_under_it() {
        let mut pan = Pan::default();
        assert!(pan.step(TouchPhase::Started, 3));
        assert!(pan.step(TouchPhase::Ended, 3));
        assert!(!pan.step(TouchPhase::Moved, 4));
        assert!(pan.step(TouchPhase::Ended, 4));
        assert!(pan.step(TouchPhase::Started, 4));
        assert!(pan.step(TouchPhase::Moved, 4));
    }

    #[test]
    fn a_move_without_a_finger_goes_nowhere() {
        assert!(!Pan::default().step(TouchPhase::Moved, 0));
    }
}
