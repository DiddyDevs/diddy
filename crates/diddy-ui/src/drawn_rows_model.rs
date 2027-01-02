//! Which items of the timeline have a row in its list. Updates inside a folded run, events the
//! settings hide, days without a message and the SDK's read marker draw nothing. A list fills its
//! view by height, so rows without any would all be built and laid out in every frame.
//!
//! Everything else counts in items: the index, the runs, the line, the pointer. Only what talks
//! to the list goes through [`DrawnRows`].

use std::collections::HashSet;
use std::ops::Range;

use diddy_core::{ItemKind, TimelineFilter, TimelineItem};
use gpui::ListState;

use crate::state_rows_model::{UpdateRun, run_row};
use crate::timeline_model::RowChange;

#[cfg(test)]
mod spec;

/// What a row shows of its item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draws {
    Item,
    /// The summary of the folded run the item begins.
    Summary,
    /// The summary of the open run the item begins, and the item.
    SummaryAndItem,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// The index of the item.
    pub item: usize,
    pub draws: Draws,
}

/// The rows of a timeline from top to bottom. The same items show as [`is_shown`] says, but for
/// those that a folded run keeps to itself. Reads the items once.
///
/// [`is_shown`]: crate::timeline_model::is_shown
pub fn drawn_rows(
    items: &[TimelineItem],
    filter: &TimelineFilter,
    runs: &[UpdateRun],
    open: &HashSet<String>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    // From the bottom up: a date shows if an event of its day does.
    let mut day_shows = false;
    for (ix, item) in items.iter().enumerate().rev() {
        let draws = match &item.kind {
            ItemKind::Event(event) if filter.shows(event) => {
                day_shows = true;
                match run_row(runs, open, ix) {
                    Some((run, true)) if run.range.start == ix => Some(Draws::SummaryAndItem),
                    Some((run, false)) if run.range.start == ix => Some(Draws::Summary),
                    Some((_, unfolded)) => unfolded.then_some(Draws::Item),
                    None => Some(Draws::Item),
                }
            }
            ItemKind::DateDivider { .. } => std::mem::take(&mut day_shows).then_some(Draws::Item),
            ItemKind::TimelineStart => Some(Draws::Item),
            ItemKind::Event(_) | ItemKind::ReadMarker => None,
        };
        rows.extend(draws.map(|draws| Row { item: ix, draws }));
    }
    rows.reverse();
    rows
}

/// What the list has to be told, in this order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListChange {
    /// The rows in `range` were replaced by `count` new ones.
    Splice { range: Range<usize>, count: usize },
    /// These rows may have another height now.
    Measure(Range<usize>),
}

impl ListChange {
    pub fn tell(&self, list: &ListState) {
        match self {
            Self::Splice { range, count } => list.splice(range.clone(), *count),
            Self::Measure(range) => list.remeasure_items(range.clone()),
        }
    }
}

/// A row the list has.
#[derive(Clone, Debug)]
struct Kept {
    /// Its item moves along with the items above it. That of a row that is `gone` is the place
    /// it was at.
    row: Row,
    gone: bool,
}

/// The rows the list has, in step with it.
#[derive(Clone, Debug, Default)]
pub struct DrawnRows(Vec<Kept>);

impl DrawnRows {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The item that row `row` draws.
    pub fn item_at(&self, row: usize) -> Option<usize> {
        self.0.get(row).map(|kept| kept.row.item)
    }

    /// The row to go to for `item`: its own, or the next one below if it has none. The number of
    /// rows if there is none either.
    pub fn row_at(&self, item: usize) -> usize {
        self.0.partition_point(|kept| kept.row.item < item)
    }

    /// The row of `item`, if it has one.
    pub fn row_of(&self, item: usize) -> Option<usize> {
        let first = self.row_at(item);
        let after = (self.0[first..].iter())
            .take_while(|kept| kept.row.item == item)
            .position(|kept| !kept.gone)?;
        Some(first + after)
    }

    /// The rows to measure again when `item` has changed in place: its own, and those beside it,
    /// as a header depends on the message above.
    pub fn around(&self, item: usize) -> Range<usize> {
        self.row_of(item).map_or(0..0, |row| {
            row.saturating_sub(1)..(row + 2).min(self.0.len())
        })
    }

    /// The items changed. The list hears of it with the next [`Self::update`]: what is drawn is
    /// known only after all changes that come together.
    pub fn follow(&mut self, change: &RowChange) {
        let RowChange::Splice { range, count } = change else {
            return;
        };
        let (from, to) = (self.row_at(range.start), self.row_at(range.end));
        for kept in &mut self.0[from..to] {
            kept.gone = true;
            kept.row.item = range.start;
        }
        for kept in &mut self.0[to..] {
            kept.row.item = kept.row.item - range.len() + count;
        }
    }

    /// Takes over `rows`, and says what has changed for the list. Rows whose item stays keep
    /// their height and their place in the view.
    pub fn update(&mut self, rows: Vec<Row>) -> Vec<ListChange> {
        let old = std::mem::take(&mut self.0);
        let mut changes = Vec::new();
        let mut measure = Vec::new();
        // The next row of `old` and of `rows`.
        let (mut from, mut to) = (0, 0);
        loop {
            let (old_start, start) = (from, to);
            // On to the next row that is in both.
            loop {
                match (old.get(from), rows.get(to)) {
                    (Some(kept), _) if kept.gone => from += 1,
                    (Some(kept), Some(row)) if kept.row.item == row.item => break,
                    (Some(kept), Some(row)) if kept.row.item > row.item => to += 1,
                    (Some(_), _) => from += 1,
                    (None, Some(_)) => to += 1,
                    (None, None) => break,
                }
            }
            if (old_start, start) != (from, to) {
                changes.push(ListChange::Splice {
                    range: start..start + (from - old_start),
                    count: to - start,
                });
                // The first and the last row keep clear of the ends of the view, and a message
                // has a header or not by the one above.
                measure.push(start.saturating_sub(1)..(to + 1).min(rows.len()));
            }
            let (Some(kept), Some(row)) = (old.get(from), rows.get(to)) else {
                break;
            };
            if kept.row.draws != row.draws {
                measure.push(to..to + 1);
            }
            from += 1;
            to += 1;
        }
        self.0 = (rows.into_iter())
            .map(|row| Kept { row, gone: false })
            .collect();
        changes.extend(
            (measure.into_iter())
                .filter(|range| !range.is_empty())
                .map(ListChange::Measure),
        );
        changes
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::state_text::{StateContent, StateKind, StateSentence};
    use diddy_core::{
        EventCategory, EventContent, EventItem, MessageRelations, MessageStyle, SendState, UserRef,
    };

    use super::*;
    use crate::state_rows_model::find_update_runs;
    use crate::timeline_model::is_shown;

    pub(super) const NO_JOINS: TimelineFilter = TimelineFilter {
        hide_membership: true,
        ..TimelineFilter::SHOW_ALL
    };

    /// An item by its name: "d…" is a date, "r…" the read marker, "s…" the start of the room,
    /// "j…" a join, and all others are messages of the person with the first letter.
    pub(super) fn item(name: &str) -> TimelineItem {
        let sender = &name[..1];
        let content = match sender {
            "j" => EventContent::State(StateContent {
                kind: StateKind::Join,
                sentence: StateSentence::NoChange,
            }),
            _ => EventContent::Message {
                style: MessageStyle::Text,
                body: name.into(),
                formatted_html: None,
                edited: false,
            },
        };
        let kind = match sender {
            "d" => ItemKind::DateDivider { timestamp_ms: 0 },
            "r" => ItemKind::ReadMarker,
            "s" => ItemKind::TimelineStart,
            _ => ItemKind::Event(EventItem {
                event_id: Some(name.into()),
                transaction_id: None,
                sender: UserRef {
                    id: sender.into(),
                    name: sender.into(),
                    avatar_url: None,
                },
                timestamp_ms: 0,
                is_own: false,
                send_state: SendState::Sent,
                read_receipts: Vec::new(),
                content,
                category: if sender == "j" {
                    EventCategory::Membership
                } else {
                    EventCategory::Message
                },
                is_state: sender == "j",
                mentions_me: false,
                card: None,
                card_action: false,
                trust: None,
                turns_on_encryption: false,
                encrypted: false,
                relations: MessageRelations::default(),
            }),
        };
        TimelineItem {
            id: name.into(),
            kind,
        }
    }

    pub(super) fn items(names: &[&str]) -> Vec<TimelineItem> {
        names.iter().map(|name| item(name)).collect()
    }

    /// The rows by the items they draw.
    fn rows_of(names: &[&str], filter: &TimelineFilter, open: &[&str]) -> Vec<(usize, Draws)> {
        let items = items(names);
        let runs = find_update_runs(&items, filter, None);
        let open = open.iter().map(|key| (*key).to_owned()).collect();
        drawn_rows(&items, filter, &runs, &open)
            .into_iter()
            .map(|row| (row.item, row.draws))
            .collect()
    }

    fn plain(items: &[usize]) -> Vec<Row> {
        let draws = Draws::Item;
        items.iter().map(|&item| Row { item, draws }).collect()
    }

    fn kept(items: &[usize]) -> DrawnRows {
        let mut rows = DrawnRows::default();
        rows.update(plain(items));
        rows
    }

    #[test]
    fn a_folded_run_is_one_row() {
        let names = ["s0", "d0", "a0", "j0", "j1", "j2", "j3", "a1"];
        let show_all = &TimelineFilter::SHOW_ALL;
        assert_eq!(
            rows_of(&names, show_all, &[]),
            [
                (0, Draws::Item),
                (1, Draws::Item),
                (2, Draws::Item),
                (3, Draws::Summary),
                (7, Draws::Item),
            ]
        );
        let open = rows_of(&names, show_all, &["j0"]);
        assert_eq!(open.len(), names.len());
        assert_eq!(open[3], (3, Draws::SummaryAndItem));
        assert_eq!(open[4], (4, Draws::Item));
    }

    #[test]
    fn thousands_of_folded_updates_are_one_row() {
        let names: Vec<String> = (0..3000).map(|n| format!("j{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(
            rows_of(&names, &TimelineFilter::SHOW_ALL, &[]),
            [(0, Draws::Summary)]
        );
        assert!(rows_of(&names, &NO_JOINS, &[]).is_empty());
    }

    #[test]
    fn without_a_folded_run_what_is_shown_has_a_row() {
        let names = [
            "d0", "j0", "d1", "j1", "r0", "a0", "d2", "r1", "d3", "j2", "b0", "d4",
        ];
        let all = items(&names);
        for filter in [TimelineFilter::SHOW_ALL, NO_JOINS] {
            let shown = (0..all.len()).filter(|&ix| is_shown(&all, ix, &filter));
            let rows = rows_of(&names, &filter, &[]);
            assert!(rows.iter().map(|(item, _)| *item).eq(shown));
        }
    }

    #[test]
    fn rows_are_found_by_their_items() {
        let rows = kept(&[1, 4, 6]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.item_at(1), Some(4));
        assert_eq!(rows.item_at(3), None);
        assert_eq!(rows.row_of(4), Some(1));
        assert_eq!(rows.row_of(5), None);
        // What draws nothing is where the row after it is.
        assert_eq!(rows.row_at(4), 1);
        assert_eq!(rows.row_at(5), 2);
        assert_eq!(rows.row_at(7), 3);
        assert_eq!(rows.around(1), 0..2);
        assert_eq!(rows.around(4), 0..3);
        assert_eq!(rows.around(5), 0..0);
    }

    #[test]
    fn a_removed_item_is_not_taken_for_the_one_in_its_place() {
        let mut rows = kept(&[0, 1, 2]);
        rows.follow(&RowChange::Splice {
            range: 1..2,
            count: 0,
        });
        assert_eq!(rows.row_of(1), Some(2));
        assert_eq!(
            rows.update(plain(&[0, 1])),
            [
                ListChange::Splice {
                    range: 1..2,
                    count: 0
                },
                ListChange::Measure(0..2),
            ]
        );
    }

    #[test]
    fn a_page_of_history_is_one_change() {
        let mut rows = kept(&[0, 2]);
        rows.follow(&RowChange::Splice {
            range: 0..0,
            count: 50,
        });
        let page: Vec<usize> = (0..50).step_by(5).chain([50, 52]).collect();
        assert_eq!(
            rows.update(plain(&page)),
            [
                ListChange::Splice {
                    range: 0..0,
                    count: 10
                },
                // The first row from before is no longer the first.
                ListChange::Measure(0..11),
            ]
        );
    }

    #[test]
    fn nothing_new_leaves_the_list_alone() {
        let mut rows = kept(&[0, 2, 3]);
        assert!(rows.update(plain(&[0, 2, 3])).is_empty());
        // An event that draws nothing came between them.
        rows.follow(&RowChange::Splice {
            range: 1..1,
            count: 1,
        });
        assert!(rows.update(plain(&[0, 3, 4])).is_empty());
    }

    #[test]
    fn a_row_that_gets_a_summary_is_measured() {
        // The "New Messages" line splits an open run: no row comes or goes.
        let mut rows = kept(&[0, 1, 2]);
        let mut split = plain(&[0, 1, 2]);
        split[1].draws = Draws::SummaryAndItem;
        assert_eq!(rows.update(split), [ListChange::Measure(1..2)]);
    }

    #[test]
    fn a_list_without_rows_gets_and_loses_them() {
        let mut rows = DrawnRows::default();
        assert!(rows.update(Vec::new()).is_empty());
        assert_eq!(rows.row_at(5), 0);
        rows.update(plain(&[1]));
        rows.follow(&RowChange::Splice {
            range: 0..2,
            count: 0,
        });
        assert_eq!(
            rows.update(Vec::new()),
            [ListChange::Splice {
                range: 0..1,
                count: 0
            }]
        );
        assert_eq!(rows.len(), 0);
    }
}
