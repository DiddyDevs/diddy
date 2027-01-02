//! The action bar follows the pointer, in every order in which its moves are
//! reported and messages come and go above.

use diddy_spec::{Model, Rule, check};

use super::*;

const MOVES: u8 = 3;

struct Pointer;

/// The message (by name, not by row) and the part of it under the pointer.
type Spot = Option<(char, Part)>;

#[derive(Clone, Debug)]
struct State {
    rows: Vec<char>,
    hover: MessageHover,
    pointer: Spot,
    /// The parts that last said the pointer is on them. A row whose bar came up under a pointer
    /// that stands still stays here until the pointer moves or the rows are drawn again.
    told: Vec<(char, Part)>,
    /// What GPUI has yet to report: a part and whether the pointer is on it.
    reports: Vec<(char, Part, bool)>,
    moves: u8,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Move(Spot),
    /// The bar comes up under the pointer.
    Cover(char),
    Report(usize),
    Prepend,
    RemoveFirst,
}

impl State {
    fn shown(&self) -> Option<char> {
        self.hover.row().and_then(|row| self.rows.get(row)).copied()
    }

    /// The parts for which `gone` holds say that the pointer left them.
    fn leave(&mut self, gone: impl Fn((char, Part)) -> bool) {
        let (left, told): (Vec<_>, Vec<_>) = std::mem::take(&mut self.told)
            .into_iter()
            .partition(|part| gone(*part));
        self.told = told;
        self.reports
            .extend(left.into_iter().map(|(row, part)| (row, part, false)));
    }

    fn enter(&mut self, (row, part): (char, Part)) {
        if !self.told.contains(&(row, part)) {
            self.told.push((row, part));
            self.reports.push((row, part, true));
        }
    }

    /// The rows are drawn again, and notice that the bar covers them.
    fn redraw(&mut self) {
        let pointer = self.pointer;
        self.leave(|part| part.1 == Part::Row && Some(part) != pointer);
    }
}

impl Model for Pointer {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            rows: vec!['x', 'a', 'b'],
            hover: MessageHover::default(),
            pointer: None,
            told: Vec::new(),
            reports: Vec::new(),
            moves: 0,
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.reports.len()).map(Action::Report).collect();
        // All reports of one move come before the next one.
        if !s.reports.is_empty() {
            return actions;
        }
        if s.moves < MOVES {
            let bar = s.shown().map(|row| Some((row, Part::Bar)));
            actions.extend(
                [None, Some(('a', Part::Row)), Some(('b', Part::Row))]
                    .into_iter()
                    .chain(bar)
                    .filter(|spot| *spot != s.pointer)
                    .map(Action::Move),
            );
            if let Some((row, Part::Row)) = s.pointer {
                actions.push(Action::Cover(row));
            }
        }
        if s.changes < 2 {
            actions.push(Action::Prepend);
            if s.rows[0] != 'a' {
                actions.push(Action::RemoveFirst);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Report(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Move(to) => {
                s.moves += 1;
                s.pointer = to;
                s.leave(|part| Some(part) != to);
                if let Some(part) = to {
                    s.enter(part);
                }
            }
            Action::Cover(row) => {
                s.moves += 1;
                s.pointer = Some((row, Part::Bar));
                s.enter((row, Part::Bar));
            }
            Action::Report(ix) => {
                let (name, part, over) = s.reports.remove(ix);
                if let Some(row) = s.rows.iter().position(|row| *row == name) {
                    s.hover.on(row, part, over);
                }
            }
            Action::Prepend => {
                s.changes += 1;
                s.rows.insert(0, 'n');
                s.hover.rows_changed(&RowChange::Splice {
                    range: 0..0,
                    count: 1,
                });
                s.redraw();
            }
            Action::RemoveFirst => {
                s.changes += 1;
                s.rows.remove(0);
                s.hover.rows_changed(&RowChange::Splice {
                    range: 0..1,
                    count: 0,
                });
                s.redraw();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the bar is at the message under the pointer",
                "◇□ (bar = message(pointer))",
                |_, s: &State| s.shown() == s.pointer.map(|(row, _)| row),
            ),
            Rule::possible(
                "the pointer gets onto the bar",
                "∃◇ (pointer = bar)",
                |_, s: &State| matches!(s.pointer, Some((_, Part::Bar))) && s.reports.is_empty(),
            ),
        ]
    }
}

#[test]
fn the_bar_follows_the_pointer() {
    check(&Pointer);
}
