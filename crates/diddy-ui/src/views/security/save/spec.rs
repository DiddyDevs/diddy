use diddy_spec::{Model, Rule, check};

use super::*;

struct Saves;

#[derive(Clone, Debug, Default)]
struct State {
    feedback: Feedback,
    issued: Vec<Rc<()>>,
    current: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Save,
    ReplaceKey,
}

impl Model for Saves {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.issued.len() < 3 {
            actions.push(Action::Save);
        }
        if s.current.is_some() {
            actions.push(Action::ReplaceKey);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Save => {
                s.current = Some(s.issued.len());
                s.issued.push(s.feedback.begin());
            }
            Action::ReplaceKey => {
                s.feedback = Feedback::default();
                s.current = None;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only the latest save of the displayed key can confirm it",
            "□ ∀ i ∈ issued: savedAfterCompletion(i) ⇔ current = i",
            |_, s: &State| {
                s.issued.iter().enumerate().all(|(i, attempt)| {
                    let mut feedback = s.feedback.clone();
                    feedback.finish(attempt, Ok("file".into()));
                    feedback.result.is_some() == (s.current == Some(i))
                })
            },
        )]
    }
}

#[test]
fn recovery_save_completions() {
    check(&Saves);
}
