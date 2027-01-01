//! Start just after Save. A replacement field may itself be saving when the
//! first response arrives.
use diddy_spec::{Model, Rule, check};

use super::*;

struct Save;

#[derive(Clone, Debug)]
struct State {
    reopened: bool,
    typed: bool,
    completion: Option<Completion>,
}

#[derive(Clone, Debug)]
enum Action {
    CancelAndReopen,
    Type,
    Respond(bool),
}

impl Model for Save {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            reopened: false,
            typed: false,
            completion: None,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        if s.completion.is_some() {
            return vec![];
        }
        let mut actions = vec![Action::Respond(true), Action::Respond(false)];
        if !s.typed {
            actions.push(Action::Type);
        }
        if !s.reopened {
            actions.push(Action::CancelAndReopen);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Respond(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::CancelAndReopen => {
                s.reopened = true;
                s.typed = false;
            }
            Action::Type => s.typed = true,
            Action::Respond(success) => {
                let submitted = Submission {
                    field: false,
                    revision: 0,
                };
                let current = Submission {
                    field: s.reopened,
                    revision: u64::from(s.typed),
                };
                s.completion = Some(submitted.complete(current, success));
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "a reopened editor ignores the response",
                "◇□ (reopened ⇒ ignore)",
                |_, s: &State| !s.reopened || s.completion == Some(Completion::Ignore),
            ),
            Rule::settled(
                "new typing survives without an old error",
                "◇□ (typed ∧ ¬reopened ⇒ keep)",
                |_, s: &State| !s.typed || s.reopened || s.completion == Some(Completion::Keep),
            ),
        ]
    }
}

#[test]
fn save_while_editing() {
    check(&Save);
}
