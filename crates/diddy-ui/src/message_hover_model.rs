//! Which message shows its action bar.
//!
//! The bar hangs over the edge of its message and covers what is under it, so
//! moving onto the bar leaves the row. GPUI reports both in either order.
//!
//! What shows at the row under the pointer is drawn under and over the messages,
//! at the places the rows noted in [`HoverRows`].

use std::collections::HashMap;

use gpui::{Bounds, Pixels};

use crate::timeline_model::RowChange;

#[cfg(test)]
mod spec;

/// The part of a message the pointer is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Row,
    Bar,
}

/// The message the pointer is on, by its row.
///
/// The bar is drawn apart from the messages. One that comes up under a pointer
/// that stands still covers its row, but the row does not say so before the
/// pointer moves again. So both are kept: what the pointer came onto last
/// counts, and after leaving the bar it may still be on the row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MessageHover {
    row: Option<usize>,
    bar: Option<usize>,
}

impl MessageHover {
    /// The row under the pointer, or under the action bar it is on.
    pub fn row(self) -> Option<usize> {
        self.bar.or(self.row)
    }

    /// The pointer came onto (`over`) or left `part` of `row`. Returns whether
    /// another row shows its bar now.
    pub fn on(&mut self, row: usize, part: Part, over: bool) -> bool {
        let before = self.row();
        match (part, over) {
            (Part::Row, true) => {
                self.row = Some(row);
                self.bar = None;
            }
            (Part::Bar, true) => self.bar = Some(row),
            // Leaving what the pointer is no longer on says nothing new.
            (Part::Row, false) if self.row == Some(row) => self.row = None,
            (Part::Bar, false) if self.bar == Some(row) => self.bar = None,
            (_, false) => {}
        }
        self.row() != before
    }

    /// Keeps the bar at its message when rows come or go above it.
    pub fn rows_changed(&mut self, change: &RowChange) {
        let RowChange::Splice { range, count } = change else {
            return;
        };
        let moved = |at: usize| {
            if range.contains(&at) {
                None
            } else if range.end <= at {
                Some(at - range.len() + count)
            } else {
                Some(at)
            }
        };
        if self.bar.is_some() {
            // The rows are drawn again, and say then which one the pointer is on.
            self.row = None;
        }
        self.row = self.row.and_then(moved);
        self.bar = self.bar.and_then(moved);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The row that shows its action bar. An open menu (`Some`) keeps the bar at
    /// its message, which may be in no row.
    pub fn bar_row(self, menu: Option<Option<usize>>) -> Option<usize> {
        menu.unwrap_or(self.row())
    }
}

/// The opacity of a colour that, over or under the same colour at `shown`, gives `wanted`.
pub fn deepen(shown: f32, wanted: f32) -> f32 {
    (wanted - shown) / (1. - shown)
}

/// A place in a row where something shows while the pointer is on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    /// The whole row, which gets a background.
    Row,
    /// The time of a message without a header.
    Time,
    /// The button after the reactions.
    AddReaction,
    /// The upper corner of the action bar, without a size.
    Bar,
}

/// Where the spots of a row were drawn last.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Places {
    pub row: Option<Bounds<Pixels>>,
    pub time: Option<Bounds<Pixels>>,
    pub add_reaction: Option<Bounds<Pixels>>,
    pub bar: Option<Bounds<Pixels>>,
}

/// What shows at each row under the pointer (`T`) and where. The rows note it
/// while they are drawn, so that the pointer can go from one to the next
/// without drawing them again.
#[derive(Debug)]
pub struct HoverRows<T>(HashMap<usize, (T, Places)>);

impl<T> Default for HoverRows<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T> HoverRows<T> {
    /// All rows are drawn again: those that no longer show are gone.
    pub fn begin_frame(&mut self) {
        self.0.clear();
    }

    /// Row `row` is built. It has no place before it is put on screen, which
    /// does not happen to rows that are only measured.
    pub fn built(&mut self, row: usize, what: T) {
        self.0.insert(row, (what, Places::default()));
    }

    pub fn placed(&mut self, row: usize, spot: Spot, bounds: Bounds<Pixels>) {
        let Some((_, places)) = self.0.get_mut(&row) else {
            return;
        };
        let place = match spot {
            Spot::Row => &mut places.row,
            Spot::Time => &mut places.time,
            Spot::AddReaction => &mut places.add_reaction,
            Spot::Bar => &mut places.bar,
        };
        *place = Some(bounds);
    }

    /// Row `row`, if it is on screen.
    pub fn get(&self, row: usize) -> Option<(&T, Places)> {
        let (what, places) = self.0.get(&row)?;
        places.row.is_some().then_some((what, *places))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    fn at(y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(y)), size(px(400.), px(22.)))
    }

    #[test]
    fn the_bar_stays_while_the_pointer_moves_onto_it() {
        let mut hover = MessageHover::default();
        assert!(hover.on(3, Part::Row, true));
        assert!(!hover.on(3, Part::Bar, true));
        assert!(!hover.on(3, Part::Row, false));
        assert_eq!(hover.row(), Some(3));
        assert!(hover.on(3, Part::Bar, false));
        assert_eq!(hover.row(), None);
    }

    #[test]
    fn the_bar_moves_with_its_message() {
        let mut hover = MessageHover::default();
        hover.on(3, Part::Row, true);
        let splice = |range: std::ops::Range<usize>, count| RowChange::Splice { range, count };
        hover.rows_changed(&splice(0..0, 30));
        assert_eq!(hover.row(), Some(33));
        hover.rows_changed(&splice(40..40, 1));
        hover.rows_changed(&RowChange::Update(33));
        assert_eq!(hover.row(), Some(33));
        hover.rows_changed(&splice(0..2, 0));
        assert_eq!(hover.row(), Some(31));
        hover.rows_changed(&splice(31..32, 0));
        assert_eq!(hover.row(), None);
    }

    #[test]
    fn a_row_covered_by_its_bar_shows_it_again_after_the_bar() {
        let mut hover = MessageHover::default();
        hover.on(3, Part::Row, true);
        // The bar came up under the pointer; the row has not said that it was left.
        assert!(!hover.on(3, Part::Bar, true));
        assert!(!hover.on(3, Part::Bar, false));
        assert_eq!(hover.row(), Some(3));
    }

    #[test]
    fn a_bar_that_went_away_does_not_keep_the_pointer() {
        let mut hover = MessageHover::default();
        hover.on(3, Part::Bar, true);
        // The editor took its place, so it never said that it was left.
        hover.on(3, Part::Row, true);
        hover.on(3, Part::Row, false);
        assert_eq!(hover.row(), None);
    }

    #[test]
    fn an_open_menu_keeps_the_bar_at_its_message() {
        let mut hover = MessageHover::default();
        hover.on(3, Part::Row, true);
        assert_eq!(hover.bar_row(None), Some(3));
        assert_eq!(hover.bar_row(Some(Some(5))), Some(5));
        assert_eq!(hover.bar_row(Some(None)), None);
        assert_eq!(hover.row(), Some(3));
    }

    #[test]
    fn a_tint_gets_as_deep_as_if_drawn_at_once() {
        for (shown, wanted) in [(0.10, 0.15), (0.06, 0.09), (0., 0.2)] {
            let over = deepen(shown, wanted);
            assert!((shown + over * (1. - shown) - wanted).abs() < 1e-6);
        }
    }

    #[test]
    fn only_rows_on_screen_have_places() {
        let mut rows = HoverRows::default();
        rows.built(3, 'a');
        rows.built(4, 'b');
        rows.placed(3, Spot::Row, at(10.));
        rows.placed(3, Spot::Time, at(12.));
        rows.placed(9, Spot::Row, at(50.));
        let (what, places) = rows.get(3).expect("it was drawn");
        assert_eq!(*what, 'a');
        assert_eq!(places.row, Some(at(10.)));
        assert_eq!(places.time, Some(at(12.)));
        assert_eq!((places.add_reaction, places.bar), (None, None));
        // Measured only, and never built.
        assert!(rows.get(4).is_none());
        assert!(rows.get(9).is_none());
    }

    #[test]
    fn rows_drawn_again_forget_where_they_were() {
        let mut rows = HoverRows::default();
        rows.built(3, 'a');
        rows.placed(3, Spot::Row, at(10.));
        rows.placed(3, Spot::AddReaction, at(12.));
        rows.begin_frame();
        assert!(rows.get(3).is_none());
        rows.built(3, 'a');
        rows.placed(3, Spot::Row, at(40.));
        let (_, places) = rows.get(3).expect("it was drawn");
        assert_eq!(places.row, Some(at(40.)));
        assert_eq!(places.add_reaction, None);
    }
}
