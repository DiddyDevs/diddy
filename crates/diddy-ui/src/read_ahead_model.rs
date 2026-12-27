//! Which rows of a list of messages have their pictures loaded before they are
//! on screen: those that come next if it is scrolled on, up to about one
//! screen of them.

use std::ops::Range;

use diddy_core::{EventContent, ItemKind, TimelineFilter, TimelineItem};

use crate::media_model::inline_box;

/// How high a row is about, besides its picture.
const ROW: f32 = 40.;
/// The most rows looked at, for long runs of rows that take no space.
const MOST_ROWS: usize = 100;

/// Which way a list goes.
#[derive(Clone, Debug, Default)]
pub struct Way {
    /// Otherwise up, as from the newest message on.
    down: bool,
    /// The first row on screen, and how much of it is above.
    top: (usize, f32),
    rows: usize,
}

impl Way {
    /// The list was drawn with `rows` rows, from `top` on.
    pub fn drawn(&mut self, top: (usize, f32), rows: usize) {
        // With other rows, `top` says nothing about where it was.
        if rows == self.rows && top != self.top {
            self.down = top > self.top;
        }
        (self.top, self.rows) = (top, rows);
    }

    /// The rows that come after those `on_screen`, the nearest first, until
    /// they fill `space`. A list tells the height of the rows below only, so
    /// `height` guesses it.
    pub fn next(
        &self,
        on_screen: Range<usize>,
        space: f32,
        height: impl Fn(usize) -> f32,
    ) -> Vec<usize> {
        let mut left = space;
        let fits = |row: &usize| {
            let fits = left > 0.;
            left -= height(*row);
            fits
        };
        if (self.down && on_screen.end < self.rows) || on_screen.start == 0 {
            let below = on_screen.end..self.rows;
            below.take(MOST_ROWS).take_while(fits).collect()
        } else {
            let above = (0..on_screen.start).rev();
            above.take(MOST_ROWS).take_while(fits).collect()
        }
    }
}

/// How high the row of `item` is about.
pub fn row_height(item: &TimelineItem, filter: &TimelineFilter) -> f32 {
    let ItemKind::Event(event) = &item.kind else {
        return ROW;
    };
    match &event.content {
        _ if !filter.shows(event) => 0.,
        EventContent::Media(media) if media.preview.is_some() => ROW + inline_box(media).1,
        // Mostly folded.
        EventContent::State(_) => 0.,
        _ => ROW,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list of `rows` rows whose first one on screen was `before` and is `now`.
    fn way(rows: usize, before: usize, now: usize) -> Way {
        let mut way = Way::default();
        way.drawn((before, 0.), rows);
        way.drawn((now, 0.), rows);
        way
    }

    #[test]
    fn a_screen_of_rows_is_read_ahead_the_way_the_list_goes() {
        let next = |way: Way, on_screen| way.next(on_screen, 300., |_| 100.);
        assert_eq!(next(way(50, 21, 20), 20..23), [19, 18, 17]);
        assert_eq!(next(way(50, 19, 20), 20..23), [23, 24, 25]);
        // Up until it was scrolled, and where nothing is left the other way.
        assert_eq!(next(way(50, 20, 20), 20..23), [19, 18, 17]);
        assert_eq!(next(way(50, 46, 47), 47..50), [46, 45, 44]);
        assert_eq!(next(way(50, 1, 0), 0..3), [3, 4, 5]);
        assert_eq!(next(way(2, 0, 0), 0..2), [0; 0]);
        assert_eq!(next(way(0, 0, 0), 0..0), [0; 0]);
    }

    #[test]
    fn scrolling_within_a_row_counts_and_new_rows_do_not() {
        let mut way = way(50, 21, 20);
        // Older messages came in above.
        way.drawn((50, 0.), 80);
        assert!(!way.down);
        way.drawn((50, 10.), 80);
        assert!(way.down);
        way.drawn((50, 10.), 80);
        assert!(way.down);
        way.drawn((50, 9.), 80);
        assert!(!way.down);
    }

    #[test]
    fn tall_rows_fill_the_screen_sooner_and_empty_ones_never() {
        let way = way(1000, 500, 499);
        assert_eq!(way.next(499..503, 300., |_| 400.), [498]);
        assert_eq!(way.next(499..503, 0., |_| 400.), [0; 0]);
        assert_eq!(way.next(499..503, 300., |_| 0.).len(), MOST_ROWS);
    }
}
