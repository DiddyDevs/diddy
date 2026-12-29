//! A lower sheet may close while a newer one stays on screen.
use super::{is_covered, open_sheet, sheet_level};
use diddy_spec::{Model, Rule, check};

struct Layers;

#[derive(Clone, Debug)]
enum Action {
    Open,
    Close(usize),
}

impl Model for Layers {
    type State = Vec<usize>;
    type Action = Action;

    fn start(&self) -> Self::State {
        Vec::new()
    }

    fn actions(&self, sheets: &Self::State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..sheets.len()).map(Action::Close).collect();
        if sheets.last().copied().unwrap_or_default() < 4 {
            actions.push(Action::Open);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, sheets: &mut Self::State, action: &Action) {
        match *action {
            Action::Open => {
                open_sheet(sheets);
            }
            Action::Close(index) => {
                sheets.remove(index);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only the last open sheet is uncovered",
            "□ (uncovered(i) ⇔ i = last)",
            |_, sheets: &Vec<usize>| {
                sheets.iter().enumerate().all(|(i, id)| {
                    let level = sheet_level(sheets, *id);
                    level == i + 1
                        && is_covered(Some(level), sheets.len()) == (i + 1 < sheets.len())
                })
            },
        )]
    }
}

#[test]
fn sheets_can_close_in_any_order() {
    check(&Layers);
}
