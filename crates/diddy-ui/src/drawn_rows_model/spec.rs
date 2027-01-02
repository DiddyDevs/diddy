//! The list of a timeline keeps to what is drawn, in every order in which messages and updates
//! come, go and change, are hidden and folded, and the reader has scrolled.

use diddy_core::TimelineDiff;
use diddy_spec::{Model, Rule, check};
use gpui::{ListAlignment, ListOffset, px};

use super::tests::{NO_JOINS, item, items};
use super::*;
use crate::state_rows_model::find_update_runs;
use crate::timeline_model::{apply_diff, is_group_start, is_shown};

const CHANGES: usize = 3;

struct Timeline;

#[derive(Clone, Debug)]
struct State {
    /// Named as [`item`] has them.
    items: Vec<String>,
    hidden: bool,
    open: bool,
    rows: DrawnRows,
    /// What each row of the list showed when it was measured, `None` for those to measure.
    list: Vec<Option<String>>,
    /// The row at the top of the view, `None` at the end of the list.
    top: Option<usize>,
    changes: usize,
}

#[derive(Clone, Debug)]
enum Action {
    /// The reader has scrolled up before anything happens.
    Scroll(usize),
    Arrive(&'static str),
    LoadOlder,
    Insert(usize, &'static str),
    Remove(usize),
    /// A message turns out to be by somebody else.
    Change(usize),
    Hide,
    Fold,
    /// The list is laid out.
    Draw,
}

impl State {
    fn all(&self) -> Vec<TimelineItem> {
        let names: Vec<&str> = self.items.iter().map(String::as_str).collect();
        items(&names)
    }

    fn filter(&self) -> TimelineFilter {
        if self.hidden {
            NO_JOINS
        } else {
            TimelineFilter::SHOW_ALL
        }
    }

    fn open(&self) -> HashSet<String> {
        let open = self.items.iter().filter(|_| self.open);
        open.cloned().collect()
    }

    fn apply(&mut self, diff: TimelineDiff) {
        let mut all = self.all();
        let Some(change) = apply_diff(&mut all, diff) else {
            return;
        };
        self.items = all.into_iter().map(|item| item.id).collect();
        self.rows.follow(&change);
        if let RowChange::Update(ix) = change {
            self.list[self.rows.around(ix)].fill(None);
        }
    }

    /// What the view does after every change, with the list itself to say where the top goes.
    fn sync(&mut self) {
        let (all, filter) = (self.all(), self.filter());
        let runs = find_update_runs(&all, &filter, None);
        let real = ListState::new(self.list.len(), ListAlignment::Bottom, px(0.));
        if let Some(item_ix) = self.top {
            real.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        for change in (self.rows).update(drawn_rows(&all, &filter, &runs, &self.open())) {
            change.tell(&real);
            match change {
                ListChange::Splice { range, count } => {
                    self.list.splice(range, std::iter::repeat_n(None, count));
                }
                ListChange::Measure(range) => self.list[range].fill(None),
            }
        }
        let top = real.logical_scroll_top().item_ix;
        self.top = (top < self.list.len()).then_some(top);
    }

    /// All that the height of a row depends on.
    fn looks(&self) -> Vec<String> {
        let (all, filter) = (self.all(), self.filter());
        let last = self.rows.len().saturating_sub(1);
        (self.rows.0.iter().enumerate())
            .map(|(ix, Kept { row, .. })| {
                let name = &self.items[row.item];
                let start = is_group_start(&all, row.item, &filter);
                let (first, last) = (ix == 0, ix == last);
                format!("{name} {:?} {start} {first} {last}", row.draws)
            })
            .collect()
    }

    fn name_at(&self, row: usize) -> Option<&String> {
        self.items.get(self.rows.item_at(row)?)
    }
}

impl Model for Timeline {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            items: ["d0", "a0", "j0", "j1", "a1", "a2"]
                .map(String::from)
                .to_vec(),
            hidden: false,
            open: false,
            rows: DrawnRows::default(),
            list: Vec::new(),
            top: None,
            changes: 0,
        };
        state.sync();
        state.list = state.looks().into_iter().map(Some).collect();
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.list.contains(&None) {
            actions.push(Action::Draw);
        }
        if s.changes == 0 && s.top.is_none() {
            actions.extend((0..s.list.len()).map(Action::Scroll));
        }
        if s.changes == CHANGES {
            return actions;
        }
        let (len, middle) = (s.items.len(), s.items.len() / 2);
        actions.extend([
            Action::Arrive("a"),
            Action::Arrive("j"),
            Action::LoadOlder,
            Action::Insert(middle, "j"),
            Action::Insert(middle, "d"),
            Action::Remove(0),
            Action::Remove(middle),
            Action::Remove(len - 1),
            Action::Hide,
            Action::Fold,
        ]);
        let by_a = (0..len).filter(|&ix| s.items[ix].starts_with('a'));
        actions.extend(by_a.take(2).map(Action::Change));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Draw)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        // No other item has it.
        let new = |kind: &str| item(&format!("{kind}{}", s.changes + 3));
        let diff = match *action {
            Action::Scroll(row) => {
                s.top = Some(row);
                return;
            }
            Action::Draw => {
                s.list = s.looks().into_iter().map(Some).collect();
                return;
            }
            Action::Hide => {
                s.hidden = !s.hidden;
                None
            }
            Action::Fold => {
                s.open = !s.open;
                None
            }
            Action::Arrive(kind) => Some(TimelineDiff::PushBack(new(kind))),
            Action::LoadOlder => Some(TimelineDiff::PushFront(new("a"))),
            Action::Insert(index, kind) => Some(TimelineDiff::Insert {
                index,
                item: new(kind),
            }),
            Action::Remove(index) => Some(TimelineDiff::Remove { index }),
            Action::Change(index) => Some(TimelineDiff::Set {
                index,
                item: item(&s.items[index].replacen('a', "b", 1)),
            }),
        };
        s.changes += 1;
        if let Some(diff) = diff {
            s.apply(diff);
        }
        s.sync();
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the list has the rows that draw something and no others",
                "□ (row(i) ⇔ shown(i) ∧ ¬folded(i)) ∧ |list| = |rows|",
                |_, s: &State| {
                    let (all, filter, open) = (s.all(), s.filter(), s.open());
                    let runs = find_update_runs(&all, &filter, None);
                    let folded = |ix: usize| {
                        runs.iter().any(|run| {
                            run.range.contains(&ix)
                                && run.range.start != ix
                                && !open.contains(&run.key)
                        })
                    };
                    s.list.len() == s.rows.len()
                        && (0..all.len()).all(|ix| {
                            let drawn = is_shown(&all, ix, &filter) && !folded(ix);
                            s.rows.row_of(ix).is_some() == drawn
                        })
                },
            ),
            Rule::always(
                "a row that looks different is measured again",
                "□ (measured(r) ⇒ measured(r) = look(r))",
                |_, s: &State| {
                    let looks = s.looks();
                    s.list.len() == looks.len()
                        && (s.list.iter().zip(&looks))
                            .all(|(then, now)| then.as_ref().is_none_or(|then| then == now))
                },
            ),
            Rule::step(
                "the row at the top of the view stays there",
                "□ (a ≠ scroll ∧ drawn′(top) ⇒ top′ = top)",
                |_, s: &State, action: &Action, after: &State| {
                    if matches!(action, Action::Scroll(_)) {
                        return true;
                    }
                    let Some(top) = s.top.and_then(|row| s.name_at(row)) else {
                        return after.top.is_none();
                    };
                    let drawn = (0..after.rows.len()).any(|row| after.name_at(row) == Some(top));
                    !drawn || after.top.and_then(|row| after.name_at(row)) == Some(top)
                },
            ),
            Rule::possible(
                "updates fold above the row at the top",
                "∃◇ (summary < top)",
                |_, s: &State| {
                    let summary =
                        (s.rows.0.iter()).position(|kept| kept.row.draws == Draws::Summary);
                    summary
                        .zip(s.top)
                        .is_some_and(|(summary, top)| summary < top)
                },
            ),
        ]
    }
}

#[test]
fn the_list_keeps_to_what_is_drawn() {
    check(&Timeline);
}
