use diddy_spec::{Model, Rule, check};

use super::*;

struct Mentions;

#[derive(Clone, Debug, Default)]
struct State {
    load: Load,
    issued: Vec<Request>,
    current: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Type,
    Sync,
    Reopen,
}

impl Model for Mentions {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.issued.len() < 3 {
            actions.push(Action::Type);
        }
        if s.current.is_some() {
            actions.extend([Action::Sync, Action::Reopen]);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Type => {
                if let Some(request) = s.load.begin("me".into()) {
                    s.current = Some(s.issued.len());
                    s.issued.push(request);
                }
            }
            Action::Sync => {
                s.load.invalidate("a", Some(&["a".into()]));
                s.current = None;
            }
            Action::Reopen => {
                s.load = Load::default();
                s.current = None;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only the current mention request may answer",
            "□ ∀ i ∈ issued: accepts(i) ⇔ current = i",
            |_, s: &State| {
                s.issued
                    .iter()
                    .enumerate()
                    .all(|(i, request)| s.load.accepts(request, "me") == (s.current == Some(i)))
            },
        )]
    }
}

#[test]
fn mention_replies() {
    check(&Mentions);
}
