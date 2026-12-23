//! Loading a space of the lobby, in every order in which the space changes,
//! one asks for more and the pages are answered or fail.

use diddy_core::SpaceChildren;
use diddy_spec::{Model, Rule, check};

use super::*;

const SPACE: &str = "!s";

struct Loading;

#[derive(Clone, Debug)]
struct State {
    tree: SpaceTree,
    in_flight: Vec<LevelRequest>,
    changes: u8,
    asks: u8,
    /// A change came in while the first page was still under way.
    changed_early: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Change,
    LoadMore,
    Answer { index: usize, ok: bool, end: bool },
}

fn waiting(tree: &SpaceTree) -> bool {
    tree.sections(|_| true)
        .iter()
        .any(|section| section.tail == Some(Tail::Loading))
}

impl Model for Loading {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let (tree, first) = SpaceTree::new(SPACE.into());
        State {
            tree,
            in_flight: vec![first],
            changes: 0,
            asks: 0,
            changed_early: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.changes < 2 {
            actions.push(Action::Change);
        }
        if s.asks < 2 {
            actions.push(Action::LoadMore);
        }
        for index in 0..s.in_flight.len() {
            for (ok, end) in [(true, true), (true, false), (false, false)] {
                actions.push(Action::Answer { index, ok, end });
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer { .. })
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Change => {
                s.changes += 1;
                s.changed_early |= s.changes == 1 && waiting(&s.tree);
                s.in_flight.extend(s.tree.refresh(SPACE));
            }
            Action::LoadMore => {
                s.asks += 1;
                s.in_flight.extend(s.tree.load_more(SPACE));
            }
            Action::Answer { index, ok, end } => {
                let request = s.in_flight.remove(index);
                let result = if ok {
                    Ok(SpaceChildren {
                        children: Vec::new(),
                        end_reached: end,
                    })
                } else {
                    Err("offline".to_owned())
                };
                s.tree.apply(&request, result);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "a space never waits for an answer that is not coming",
                "◇□ ¬loading",
                |_, s: &State| !waiting(&s.tree),
            ),
            Rule::possible(
                "a space changes while it first loads",
                "∃◇ changed_early",
                |_, s: &State| s.changed_early,
            ),
        ]
    }
}

#[test]
fn a_lobby_does_not_stay_on_its_placeholder() {
    check(&Loading);
}
