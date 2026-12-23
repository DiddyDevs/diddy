//! Which message shows its action bar.
//!
//! The bar hangs over the edge of its message and covers what is under it, so
//! moving onto the bar leaves the row. GPUI reports both in either order.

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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MessageHover(Option<(usize, Part)>);

impl MessageHover {
    /// The row that shows its action bar.
    pub fn row(self) -> Option<usize> {
        self.0.map(|(row, _)| row)
    }

    /// The pointer came onto (`over`) or left `part` of `row`. Returns whether
    /// another row shows its bar now.
    pub fn on(&mut self, row: usize, part: Part, over: bool) -> bool {
        let before = self.row();
        if over {
            self.0 = Some((row, part));
        } else if self.0 == Some((row, part)) {
            // Leaving what the pointer is no longer on says nothing new.
            self.0 = None;
        }
        self.row() != before
    }

    /// Keeps the bar at its message when rows come or go above it.
    pub fn rows_changed(&mut self, change: &RowChange) {
        let (Some((row, _)), RowChange::Splice { range, count }) = (&mut self.0, change) else {
            return;
        };
        if range.contains(row) {
            self.0 = None;
        } else if range.end <= *row {
            *row = *row - range.len() + count;
        }
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
