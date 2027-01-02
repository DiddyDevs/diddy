//! The message search page as the rows of one list, so that only those in view are built: the
//! filters, and under them the results with one card for each room.

use super::{SearchList, SearchStatus};

/// What one row of the page shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchRow {
    /// The search field and the filters, which scroll along.
    Controls,
    /// In place of results while there are none.
    NoHits,
    /// What was searched for.
    Title,
    /// The room of the card below, whose first hit this is.
    Room {
        hit: usize,
        event_id: String,
    },
    /// A piece of a room's card.
    Hit {
        /// Index into [`SearchList::hits`].
        hit: usize,
        event_id: String,
        /// It starts or ends the card, which is round there.
        top: bool,
        bottom: bool,
    },
    End(ListEnd),
    /// The room left free under everything.
    Foot,
}

/// What follows the results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListEnd {
    /// More are on their way, or come as one scrolls.
    Skeleton,
    /// How far a private search has looked.
    History,
    Failed,
}

impl SearchRow {
    /// The same for two rows that look alike, wherever they are.
    pub fn key(&self) -> String {
        match self {
            Self::Controls => "controls".to_owned(),
            Self::NoHits => "no hits".to_owned(),
            Self::Title => "title".to_owned(),
            Self::Room { event_id, .. } => format!("room {event_id}"),
            Self::Hit {
                event_id,
                top,
                bottom,
                ..
            } => format!("hit {top} {bottom} {event_id}"),
            Self::End(end) => format!("end {end:?}"),
            Self::Foot => "foot".to_owned(),
        }
    }

    /// Whether it is about the same thing, if perhaps in another place of its card.
    fn stands_for(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Hit { event_id, .. }, Self::Hit { event_id: id, .. })
            | (Self::Room { event_id, .. }, Self::Room { event_id: id, .. }) => event_id == id,
            _ => self == other,
        }
    }
}

/// What to show under the results of `list`, if anything.
pub fn list_end(list: &SearchList) -> Option<ListEnd> {
    match list.status() {
        SearchStatus::Loading => Some(ListEnd::Skeleton),
        SearchStatus::More if list.private() => Some(ListEnd::History),
        SearchStatus::More => Some(ListEnd::Skeleton),
        SearchStatus::Failed(_) => Some(ListEnd::Failed),
        SearchStatus::End => (list.private() && list.unreadable() > 0).then_some(ListEnd::History),
        SearchStatus::Idle => None,
    }
}

pub fn search_rows(list: &SearchList) -> Vec<SearchRow> {
    let hits = list.hits();
    if hits.is_empty() {
        return vec![SearchRow::Controls, SearchRow::NoHits, SearchRow::Foot];
    }
    let mut rows = vec![SearchRow::Controls, SearchRow::Title];
    for group in list.groups() {
        let (first, end) = (group.hits.start, group.hits.end);
        rows.push(SearchRow::Room {
            hit: first,
            event_id: hits[first].event_id.clone(),
        });
        rows.extend(group.hits.map(|hit| SearchRow::Hit {
            hit,
            event_id: hits[hit].event_id.clone(),
            top: hit == first,
            bottom: hit + 1 == end,
        }));
    }
    rows.extend(list_end(list).map(SearchRow::End));
    rows.push(SearchRow::Foot);
    rows
}

/// Where the row at `at` of `old` is in `new`, to keep it in its place on screen when other
/// results come in around it.
pub fn place_of(old: &[SearchRow], at: usize, new: &[SearchRow]) -> Option<usize> {
    let row = old.get(at)?;
    new.iter().position(|other| other.stands_for(row))
}

#[cfg(test)]
mod tests {
    use diddy_core::{HistoryPage, SearchHit, SearchOrder};

    use super::super::tests::{page, room};
    use super::*;
    use crate::space_model::changed_rows;

    /// The rows in short: the edges of a card are `[` and `]`.
    fn shown(rows: &[SearchRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                SearchRow::Hit {
                    event_id,
                    top,
                    bottom,
                    ..
                } => format!(
                    "{}{event_id}{}",
                    if *top { "[" } else { "" },
                    if *bottom { "]" } else { "" }
                ),
                row => row.key(),
            })
            .collect()
    }

    fn change(old: &[SearchRow], new: &[SearchRow]) -> Option<(std::ops::Range<usize>, usize)> {
        let keys = |rows: &[SearchRow]| rows.iter().map(SearchRow::key).collect::<Vec<_>>();
        changed_rows(&keys(old), &keys(new))
    }

    fn two_rooms() -> SearchList {
        let mut list = SearchList::default();
        let first = list
            .search("text", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        list.apply(
            first.generation,
            page(&[("!a", "$1"), ("!a", "$2"), ("!b", "$3")], Some("t1")),
        );
        list
    }

    fn history(hits: &[(&str, u64)], next: Option<&str>, unreadable: usize) -> HistoryPage {
        HistoryPage {
            hits: hits
                .iter()
                .map(|(event, sent)| SearchHit {
                    room_id: "!dm".into(),
                    event_id: (*event).into(),
                    sender_id: "@a:x".into(),
                    sender_name: "A".into(),
                    timestamp_ms: *sent,
                    snippet: "text".into(),
                    trust: None,
                })
                .collect(),
            next: next.map(str::to_owned),
            unreadable,
            ..HistoryPage::default()
        }
    }

    /// A search on this device that has found `hits`.
    fn private(hits: &[(&str, u64)]) -> SearchList {
        let mut dm = room("!dm", "Ann");
        dm.is_encrypted = true;
        let mut list = SearchList::default();
        let first = list
            .search("text", Some(vec!["!dm".into()]), SearchOrder::Recent, &[dm])
            .unwrap();
        list.apply_history(first.generation, Ok(history(hits, Some("t1"), 0)));
        list
    }

    #[test]
    fn every_room_has_a_header_and_one_round_card() {
        let rows = search_rows(&two_rooms());
        assert_eq!(
            shown(&rows),
            [
                "controls",
                "title",
                "room $1",
                "[$1",
                "$2]",
                "room $3",
                "[$3]",
                "end Skeleton",
                "foot"
            ]
        );
    }

    #[test]
    fn every_hit_has_its_own_row() {
        let list = two_rooms();
        let hits: Vec<&str> = search_rows(&list)
            .iter()
            .filter_map(|row| match row {
                SearchRow::Hit { hit, .. } => Some(list.hits()[*hit].event_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(hits, ["$1", "$2", "$3"]);
    }

    #[test]
    fn without_hits_one_row_says_why() {
        let mut list = SearchList::default();
        let empty = [SearchRow::Controls, SearchRow::NoHits, SearchRow::Foot];
        assert_eq!(search_rows(&list), empty);
        let first = list
            .search("text", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        assert_eq!(search_rows(&list), empty);
        list.apply(first.generation, Err("offline".into()));
        assert_eq!(search_rows(&list), empty);
    }

    #[test]
    fn the_next_page_replaces_only_the_end_of_the_list() {
        let mut list = two_rooms();
        let before = search_rows(&list);
        let next = list.load_more().unwrap();
        // The placeholders stay while it is on its way.
        assert_eq!(change(&before, &search_rows(&list)), None);
        list.apply(next.generation, page(&[("!b", "$4"), ("!a", "$5")], None));
        let after = search_rows(&list);
        assert_eq!(
            shown(&after)[5..],
            ["room $3", "[$3", "$4]", "room $5", "[$5]", "foot"]
        );
        // `$3` no longer ends its card and is measured again; those above are not.
        assert_eq!(change(&before, &after), Some((6..8, 4)));
        assert_eq!(place_of(&before, 6, &after), Some(6));
    }

    #[test]
    fn a_hit_keeps_its_place_when_newer_ones_come_in_above() {
        let mut list = private(&[("$b", 20), ("$a", 10)]);
        let before = search_rows(&list);
        assert_eq!(shown(&before)[3..5], ["[$b", "$a]"]);
        let older = list.load_more().unwrap();
        let more = history(&[("$c", 30), ("$old", 1)], None, 0);
        list.apply_history(older.generation, Ok(more));
        let after = search_rows(&list);
        assert_eq!(shown(&after)[3..7], ["[$c", "$b", "$a", "$old]"]);
        assert_eq!(place_of(&before, 0, &after), Some(0));
        assert_eq!(place_of(&before, 3, &after), Some(4));
        assert_eq!(place_of(&before, 4, &after), Some(5));
        // What was there is gone, and there never was a row 50.
        assert_eq!(place_of(&before, 5, &after), None);
        assert_eq!(place_of(&before, 50, &after), None);
    }

    #[test]
    fn the_end_says_how_the_search_stands() {
        let mut list = two_rooms();
        assert_eq!(list_end(&list), Some(ListEnd::Skeleton));
        let next = list.load_more().unwrap();
        assert_eq!(list_end(&list), Some(ListEnd::Skeleton));
        list.apply(next.generation, Err("offline".into()));
        assert_eq!(list_end(&list), Some(ListEnd::Failed));
        let again = list.retry().unwrap();
        list.apply(again.generation, page(&[], None));
        assert_eq!(list_end(&list), None);

        // On this device a click looks further, and what was not readable stays said.
        for (unreadable, end) in [(0, None), (2, Some(ListEnd::History))] {
            let mut list = private(&[("$a", 10)]);
            assert_eq!(list_end(&list), Some(ListEnd::History));
            let older = list.load_more().unwrap();
            assert_eq!(list_end(&list), Some(ListEnd::Skeleton));
            list.apply_history(older.generation, Ok(history(&[], None, unreadable)));
            assert_eq!(list_end(&list), end);
        }
    }

    #[test]
    fn a_change_of_the_hits_is_a_new_revision() {
        let mut list = SearchList::default();
        let start = list.revision();
        let first = list
            .search("text", Some(Vec::new()), SearchOrder::Recent, &[])
            .unwrap();
        let searched = list.revision();
        assert_ne!(searched, start);
        list.apply(first.generation, page(&[("!a", "$1")], Some("t1")));
        let found = list.revision();
        assert_ne!(found, searched);
        // Asking for more changes no hit, and neither does an answer nobody waits for.
        list.load_more().unwrap();
        assert!(!list.apply(first.generation + 1, page(&[("!a", "$2")], None)));
        assert_eq!(list.revision(), found);
    }
}
