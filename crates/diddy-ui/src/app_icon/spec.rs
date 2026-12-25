//! Choosing icons faster than the system changes them, with its answers in every order.

use diddy_spec::{Model, Rule, check};

use super::*;

const TAPS: u8 = 3;

struct Picker;

#[derive(Clone, Debug)]
struct State {
    choice: IconChoice,
    /// What the home screen shows.
    system: &'static str,
    /// Choices the system has not answered, with their turns.
    asked: Vec<(u64, &'static str)>,
    last_tapped: Option<&'static str>,
    taps: u8,
    refused: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Tap(&'static str),
    Changes(usize),
    Refuses(usize),
}

impl Model for Picker {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            choice: IconChoice::default(),
            system: "pink",
            asked: Vec::new(),
            last_tapped: None,
            taps: 0,
            refused: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let answers = (0..s.asked.len()).flat_map(|at| [Action::Changes(at), Action::Refuses(at)]);
        let mut actions: Vec<_> = answers.collect();
        if s.taps < TAPS {
            actions.extend(["pink", "blue", "black"].map(Action::Tap));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Tap(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Tap(id) => {
                s.taps += 1;
                s.last_tapped = Some(id);
                let turn = s.choice.choose(id);
                s.asked.push((turn, id));
            }
            Action::Changes(at) => {
                let (turn, id) = s.asked.remove(at);
                s.system = id;
                s.choice.answered(turn);
            }
            Action::Refuses(at) => {
                let (turn, _) = s.asked.remove(at);
                s.refused |= s.choice.answered(turn);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a tap moves the mark at once",
                "□ (tap(i) ⇒ shown′ = i)",
                |_, _, action, after: &State| match action {
                    Action::Tap(id) => after.choice.shown(after.system) == *id,
                    _ => true,
                },
            ),
            Rule::always(
                "the mark stays on the last choice until the system answers it",
                "□ (asked(turn) ⇒ shown = tapped)",
                |_, s: &State| {
                    let waits = s.asked.iter().any(|(turn, _)| *turn == s.choice.turn);
                    !waits || Some(s.choice.shown(s.system)) == s.last_tapped
                },
            ),
            Rule::settled(
                "in the end the mark is on the icon the system shows",
                "◇□ (shown = system)",
                |_, s: &State| s.choice.shown(s.system) == s.system,
            ),
            Rule::possible(
                "the system refuses the last choice",
                "∃◇ refused",
                |_, s: &State| s.refused,
            ),
        ]
    }
}

#[test]
fn the_mark_is_where_the_user_and_the_system_have_it() {
    check(&Picker);
}
