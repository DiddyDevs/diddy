//! When a finger on a bar has tapped. GPUI only knows a tap as a finger that rests on one point,
//! for less than half a second, and never while something glides. The buttons of the system are
//! more patient: what counts is where the finger is lifted, however long that takes and whatever
//! still scrolls elsewhere. This judges the touches on bars that way.

use gpui::BackGesturePhase;

/// How far from where it came down a finger may be lifted, as on a button of the system.
pub const PATIENT: f32 = 44.;
/// The same for a finger that GPUI would let scroll from there on.
pub const STRICT: f32 = 8.;

type Point = (f32, f32);

fn length((x, y): Point) -> f32 {
    x.hypot(y)
}

/// The finger on a bar.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tap {
    held: Option<Held>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    from: Point,
    moved: Point,
    slack: f32,
}

impl Tap {
    /// A finger came down on a bar `at`. The first one decides, a bar in a bar changes nothing.
    pub fn hold(&mut self, at: Point, slack: f32) {
        self.held.get_or_insert(Held {
            from: at,
            moved: (0., 0.),
            slack,
        });
    }

    pub fn move_to(&mut self, at: Point) {
        if let Some(held) = &mut self.held {
            held.moved = (at.0 - held.from.0, at.1 - held.from.1);
        }
    }

    pub fn move_by(&mut self, by: Point) {
        if let Some(held) = &mut self.held {
            held.moved = (held.moved.0 + by.0, held.moved.1 + by.1);
        }
    }

    /// The finger was lifted. Returns where it tapped, if it did: where it came down.
    pub fn lift(&mut self) -> Option<Point> {
        let held = self.held.take()?;
        (length(held.moved) <= held.slack).then_some(held.from)
    }

    /// The system took the finger away.
    pub fn cancel(&mut self) {
        self.held = None;
    }
}

/// Whether a finger that came down while something glides is meant for what lies under it.
/// Where the gliding thing is, it only stops it, as everywhere on a phone. `glides` is unknown
/// for what does not say where it is, and the finger then only stops it as well.
pub fn is_beside_glide(on_what_glides: Option<bool>, on_bar: bool) -> bool {
    on_bar || on_what_glides == Some(false)
}

/// How far a finger slips when it means to tap, once the system took it for a swipe back.
const SLIP: f32 = 28.;

/// Swipes back that begin on the back button. The button lies at the very edge where the system
/// waits for that swipe, and a thumb that slips a little to the right while it taps becomes one:
/// the button never hears of it, and as a swipe it is too short to go back.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slip {
    on_button: bool,
    /// The furthest the finger has been, in px.
    furthest: f32,
}

impl Slip {
    /// Takes in a step of the swipe and says what it amounts to.
    pub fn step(
        &mut self,
        phase: BackGesturePhase,
        travel: f32,
        on_button: bool,
    ) -> BackGesturePhase {
        if phase == BackGesturePhase::Started {
            *self = Self {
                on_button,
                furthest: 0.,
            };
        }
        self.furthest = self.furthest.max(travel);
        let tapped = self.on_button && self.furthest <= SLIP;
        if phase == BackGesturePhase::Cancelled && tapped {
            BackGesturePhase::Committed
        } else {
            phase
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finger_that_rolls_a_little_still_taps_where_it_came_down() {
        let mut tap = Tap::default();
        tap.hold((20., 86.), PATIENT);
        for at in [(24., 90.), (33., 99.), (31., 97.)] {
            tap.move_to(at);
        }
        assert_eq!(tap.lift(), Some((20., 86.)));
        assert_eq!(tap.lift(), None, "once");
    }

    #[test]
    fn a_finger_that_leaves_the_button_and_comes_back_taps_and_one_that_stays_away_does_not() {
        let mut tap = Tap::default();
        tap.hold((20., 86.), PATIENT);
        tap.move_to((20., 200.));
        tap.move_to((22., 88.));
        assert!(tap.lift().is_some());
        tap.hold((20., 86.), PATIENT);
        tap.move_to((20., 200.));
        assert_eq!(tap.lift(), None);
    }

    #[test]
    fn a_finger_that_scrolls_on_does_not_tap() {
        let mut tap = Tap::default();
        tap.hold((200., 700.), STRICT);
        tap.move_by((0., -5.));
        tap.move_by((0., -5.));
        assert_eq!(tap.lift(), None);
    }

    #[test]
    fn a_touch_the_system_took_is_no_tap() {
        let mut tap = Tap::default();
        tap.hold((5., 86.), PATIENT);
        tap.cancel();
        assert_eq!(tap.lift(), None);
        // Nothing is left of it for the next finger.
        tap.hold((300., 86.), PATIENT);
        assert_eq!(tap.lift(), Some((300., 86.)));
    }

    #[test]
    fn a_bar_in_a_bar_changes_nothing() {
        let mut tap = Tap::default();
        tap.hold((20., 86.), PATIENT);
        tap.hold((20., 86.), STRICT);
        tap.move_to((40., 86.));
        assert!(tap.lift().is_some());
    }

    #[test]
    fn what_glides_is_only_stopped_and_everything_else_is_tapped() {
        assert!(!is_beside_glide(Some(true), false));
        assert!(is_beside_glide(Some(false), false));
        assert!(!is_beside_glide(None, false));
        // A bar never glides itself, though a list may reach under it.
        assert!(is_beside_glide(Some(true), true));
        assert!(is_beside_glide(None, true));
    }

    fn swipe(travels: &[f32], on_button: bool, end: BackGesturePhase) -> BackGesturePhase {
        let mut slip = Slip::default();
        slip.step(BackGesturePhase::Started, 0., on_button);
        for travel in travels {
            let step = slip.step(BackGesturePhase::Progressed, *travel, on_button);
            assert_eq!(step, BackGesturePhase::Progressed);
        }
        slip.step(end, travels.last().copied().unwrap_or(0.), on_button)
    }

    #[test]
    fn a_thumb_that_slips_on_the_back_button_goes_back() {
        use BackGesturePhase::{Cancelled, Committed};
        assert_eq!(swipe(&[6., 14.], true, Cancelled), Committed);
        // A swipe one thought better of, and a slip elsewhere at the edge.
        assert_eq!(swipe(&[60., 120., 10.], true, Cancelled), Cancelled);
        assert_eq!(swipe(&[6., 14.], false, Cancelled), Cancelled);
        assert_eq!(swipe(&[60., 200.], false, Committed), Committed);
    }
}
