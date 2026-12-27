//! The light on what a finger rests on: which touch it is about, and which views have to be drawn
//! again for it. A tap must not cost a redraw of everything on screen.

use gpui::{Pixels, Size};

#[cfg(test)]
mod spec;

/// Where a mark is, by its height on the screen and its size: a screen that slides aside takes the
/// light along, and what comes to lie under the finger gets none.
pub type Place = (Pixels, Size<Pixels>);

/// The touch the lights are about. `V` is the id of a view.
#[derive(Clone, Debug)]
pub struct Press<V> {
    /// Counts the touches, so that what an earlier one left behind does not end a later one.
    turn: u64,
    lit: bool,
    /// What the finger is on.
    on: Option<Place>,
    /// The marks on screen when the finger came down and those drawn under it since, each with the
    /// view that draws it. More than one can be in the same place.
    marks: Vec<(Place, V)>,
    /// The views whose last drawing shows a light, also one of an earlier touch.
    shown: Vec<V>,
}

impl<V> Press<V> {
    pub const fn idle() -> Self {
        Self {
            turn: 0,
            lit: false,
            on: None,
            marks: Vec::new(),
            shown: Vec::new(),
        }
    }

    pub fn turn(&self) -> u64 {
        self.turn
    }
}

impl<V: Copy + PartialEq> Press<V> {
    /// A finger comes down. Every mark on screen has to say then where it [`Self::is_there`], and
    /// after them those under the finger that it is [`Self::touched`].
    pub fn start(&mut self) -> u64 {
        self.turn += 1;
        self.lit = false;
        self.on = None;
        self.marks.clear();
        self.turn
    }

    /// `view` shows a mark at `place`.
    pub fn is_there(&mut self, place: Place, view: V) {
        if !self.marks.contains(&(place, view)) {
            self.marks.push((place, view));
        }
    }

    /// The finger is on the mark at `place`, unless it is on one in front of it, which said so
    /// before.
    pub fn touched(&mut self, place: Place) {
        self.on.get_or_insert(place);
    }

    /// `view` draws its mark at `place`. Returns whether it is lit.
    pub fn draw(&mut self, place: Place, view: V) -> bool {
        if self.on != Some(place) {
            return false;
        }
        self.is_there(place, view);
        if self.lit && !self.shown.contains(&view) {
            self.shown.push(view);
        }
        self.lit
    }

    /// Lights what was touched last, or puts the light out, unless there was another touch since
    /// `turn`. Returns the views to draw again.
    pub fn light(&mut self, turn: u64, lit: bool) -> Vec<V> {
        if self.turn != turn || self.lit == lit {
            return Vec::new();
        }
        self.lit = lit;
        let mut views = self.put_out();
        if lit {
            for (place, view) in &self.marks {
                if self.on == Some(*place) && !views.contains(view) {
                    views.push(*view);
                }
            }
        }
        views
    }

    /// The touch turns out to be no press. Also takes back a light that is still to come. Returns
    /// the views to draw again.
    pub fn cancel(&mut self) -> Vec<V> {
        self.start();
        self.put_out()
    }

    fn put_out(&mut self) -> Vec<V> {
        std::mem::take(&mut self.shown)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{px, size};

    use super::*;

    fn row(ix: u8) -> Place {
        (px(f32::from(ix) * 44.), size(px(390.), px(44.)))
    }

    /// A finger on the row `on`, with a mark of the list 1 in each of the rows 0 to 2 and one of
    /// the bar 2 in row 9.
    fn touch(press: &mut Press<u8>, on: Option<u8>) -> u64 {
        let turn = press.start();
        for ix in 0..3 {
            press.is_there(row(ix), 1);
        }
        press.is_there(row(9), 2);
        if let Some(ix) = on {
            press.touched(row(ix));
        }
        turn
    }

    #[test]
    fn a_tap_redraws_only_the_view_it_is_on() {
        let mut press = Press::idle();
        let turn = touch(&mut press, Some(1));
        assert_eq!(press.light(turn, true), [1]);
        assert!(!press.draw(row(0), 1));
        assert!(press.draw(row(1), 1));
        assert_eq!(press.light(turn, false), [1]);
        assert!(!press.draw(row(1), 1));
    }

    #[test]
    fn a_tap_on_nothing_redraws_nothing() {
        let mut press = Press::idle();
        let turn = touch(&mut press, None);
        assert!(press.light(turn, true).is_empty());
        assert!(press.light(turn, false).is_empty());
        assert!(press.cancel().is_empty());
    }

    #[test]
    fn views_with_marks_in_the_same_place_light_together() {
        let mut press = Press::<u8>::idle();
        press.start();
        press.is_there(row(0), 1);
        press.is_there(row(0), 2);
        press.touched(row(0));
        // Comes to lie beside them before the light is on.
        assert!(!press.draw(row(0), 3));
        assert_eq!(press.light(press.turn(), true), [1, 2, 3]);
    }

    #[test]
    fn a_light_goes_out_where_it_was_drawn() {
        let mut press = Press::idle();
        let turn = touch(&mut press, Some(1));
        press.light(turn, true);
        press.draw(row(1), 1);
        // Another screen takes the row along.
        press.draw(row(1), 7);
        assert_eq!(press.light(turn, false), [1, 7]);
    }

    #[test]
    fn a_new_touch_ends_the_light_of_the_one_before() {
        let mut press = Press::idle();
        let first = touch(&mut press, Some(1));
        press.light(first, true);
        press.draw(row(1), 1);
        let second = touch(&mut press, None);
        assert!(press.light(first, false).is_empty());
        assert_eq!(press.light(second, true), [1]);
    }

    #[test]
    fn scrolling_takes_the_light_back() {
        let mut press = Press::idle();
        let turn = touch(&mut press, Some(1));
        press.light(turn, true);
        press.draw(row(1), 1);
        assert_eq!(press.cancel(), [1]);
        assert!(press.light(turn, true).is_empty());
        assert!(!press.draw(row(1), 1));
    }
}
