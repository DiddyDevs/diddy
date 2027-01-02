//! Keeps the list of the timeline to the rows that draw something: the rules are in
//! `drawn_rows_model`. The list counts in rows, all else in items.

use std::ops::Range;

use super::TimelineView;
use crate::drawn_rows_model::{DrawnRows, drawn_rows};

impl TimelineView {
    /// Gives the list the rows there are now. Comes after every change of the items, the filter,
    /// the runs and which of them are open.
    pub(super) fn sync_rows(&mut self) {
        let rows = drawn_rows(&self.items, &self.filter, &self.runs, &self.open_runs);
        for change in self.rows.update(rows) {
            change.tell(&self.list);
        }
    }

    /// Forgets all rows and where the list was scrolled to.
    pub(super) fn reset_rows(&mut self) {
        self.rows = DrawnRows::default();
        self.list.reset(0);
    }

    pub(super) fn remeasure_rows(&self, rows: Range<usize>) {
        if !rows.is_empty() {
            self.list.remeasure_items(rows);
        }
    }

    /// The height of item `ix` may be another now.
    pub(super) fn remeasure_item(&self, ix: usize) {
        if let Some(row) = self.rows.row_of(ix) {
            self.remeasure_rows(row..row + 1);
        }
    }

    /// What the first row shows above its item has changed.
    pub(super) fn remeasure_first(&self) {
        self.remeasure_rows(0..self.rows.len().min(1));
    }
}
