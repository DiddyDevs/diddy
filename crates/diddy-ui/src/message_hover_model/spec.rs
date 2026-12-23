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
    /// What GPUI has yet to report: a part and whether the pointer is on it.
    reports: Vec<(char, Part, bool)>,
    moves: u8,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Move(Spot),
    Report(usize),
    Prepend,
    RemoveFirst,
}

impl State {
    fn shown(&self) -> Option<char> {
        self.hover.row().and_then(|row| self.rows.get(row)).copied()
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
                let left = s.pointer.map(|(row, part)| (row, part, false));
                let entered = to.map(|(row, part)| (row, part, true));
                s.reports.extend(left.into_iter().chain(entered));
                s.pointer = to;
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
            }
            Action::RemoveFirst => {
                s.changes += 1;
                s.rows.remove(0);
                s.hover.rows_changed(&RowChange::Splice {
                    range: 0..1,
                    count: 0,
                });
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
