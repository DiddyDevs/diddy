//! When a finger that drags puts the keyboard away. With it up a room has about half the screen,
//! and whoever drags the messages down wants to read them.

use gpui::TouchPhase;

/// How far a finger goes before the keyboard leaves.
const FAR: f32 = 24.;

/// Which way a finger has to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Down only, as over messages: going up is how one gets back to the newest.
    Down,
    /// Down or up, as over the results of a search.
    Any,
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    way: Way,
    /// How far down it has gone since it came down; less than nothing is up.
    down: f32,
    /// It has moved, and not to the side.
    upright: bool,
}

/// The finger on what can be dragged.
#[derive(Clone, Copy, Debug, Default)]
pub struct LetGo {
    drag: Option<Drag>,
}

impl LetGo {
    /// A step of a finger that moved `by` so much. `on_it` is set as it comes down on what
    /// listens, and `keyboard` says whether the keyboard is up. Whether the keyboard is to leave
    /// now.
    pub fn step(
        &mut self,
        phase: TouchPhase,
        by: (f32, f32),
        on_it: Option<Way>,
        keyboard: bool,
    ) -> bool {
        if phase == TouchPhase::Started {
            self.drag = on_it.filter(|_| keyboard).map(|way| Drag {
                way,
                down: 0.,
                upright: false,
            });
        }
        // What moves after the lift is momentum.
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.drag = None;
        }
        let Some(drag) = &mut self.drag else {
            return false;
        };
        let (x, y) = by;
        if (x, y) == (0., 0.) {
            return false;
        }
        // The first movement says what the drag is. To the side it is a swipe to reply, or meant
        // for what scrolls that way, such as a code block.
        if !drag.upright && x.abs() > y.abs() {
            self.drag = None;
            return false;
        }
        drag.upright = true;
        drag.down += y;
        let far = match drag.way {
            Way::Down => drag.down >= FAR,
            Way::Any => drag.down.abs() >= FAR,
        };
        // It answers once in a drag.
        self.drag = self.drag.filter(|_| !far);
        far
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    /// A finger that came down with the keyboard up.
    fn held(way: Way) -> LetGo {
        let mut finger = LetGo::default();
        assert!(!finger.step(TouchPhase::Started, (0., 0.), Some(way), true));
        finger
    }

    fn moves(finger: &mut LetGo, x: f32, y: f32) -> bool {
        finger.step(TouchPhase::Moved, (x, y), None, true)
    }

    #[test]
    fn a_drag_has_to_go_some_way() {
        let mut finger = held(Way::Down);
        assert!(!moves(&mut finger, 0., 23.));
        assert!(moves(&mut finger, 0., 1.));
    }

    #[test]
    fn it_answers_once_in_a_drag() {
        let mut finger = held(Way::Down);
        assert!(moves(&mut finger, 0., 30.));
        assert!(!moves(&mut finger, 0., 100.));
    }

    #[test]
    fn going_up_takes_away_from_the_way_down() {
        let mut finger = held(Way::Down);
        assert!(!moves(&mut finger, 0., 20.));
        assert!(!moves(&mut finger, 0., -10.));
        assert!(!moves(&mut finger, 0., 13.));
        assert!(moves(&mut finger, 0., 1.));
    }

    #[test]
    fn only_results_let_go_on_the_way_up() {
        assert!(!moves(&mut held(Way::Down), 0., -100.));
        assert!(moves(&mut held(Way::Any), 0., -24.));
        assert!(moves(&mut held(Way::Any), 0., 24.));
    }

    #[test]
    fn a_drag_that_starts_sideways_is_something_else() {
        let mut finger = held(Way::Down);
        assert!(!moves(&mut finger, 10., 4.));
        assert!(!moves(&mut finger, 0., 100.));
        // Later on a finger may wander.
        let mut finger = held(Way::Down);
        assert!(!moves(&mut finger, 0., 10.));
        assert!(!moves(&mut finger, 20., 1.));
        assert!(moves(&mut finger, 0., 14.));
    }

    #[test]
    fn momentum_keeps_the_keyboard() {
        let mut finger = held(Way::Down);
        assert!(!finger.step(TouchPhase::Ended, (0., 0.), None, true));
        assert!(!moves(&mut finger, 0., 100.));
    }

    #[test]
    fn nothing_happens_without_a_keyboard_or_beside_it() {
        for (on_it, keyboard) in [(Some(Way::Down), false), (None, true)] {
            let mut finger = LetGo::default();
            finger.step(TouchPhase::Started, (0., 0.), on_it, keyboard);
            assert!(!moves(&mut finger, 0., 100.), "{on_it:?} {keyboard}");
        }
    }
}
