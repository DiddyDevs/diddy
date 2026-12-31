use diddy_spec::{Model, Rule, check};

use super::{Access, AccessSource, Alerts, Prompt};

struct Permission;

#[derive(Clone, Debug, Default)]
struct State {
    generation: u64,
    reads: Vec<AccessSource>,
    current: Option<usize>,
    answered: bool,
}

impl State {
    fn alerts(&self) -> Alerts {
        Alerts {
            generation: self.generation,
            prompt: Prompt {
                pending: !self.answered,
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug)]
enum Action {
    Refresh,
    Answer,
}

impl Model for Permission {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.reads.len() < 3 {
            actions.push(Action::Refresh);
        }
        if !s.answered {
            actions.push(Action::Answer);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let mut alerts = s.alerts();
        match action {
            Action::Refresh => {
                s.current = Some(s.reads.len());
                s.reads.push(alerts.begin_refresh());
            }
            Action::Answer => {
                alerts.update_access(AccessSource::Prompt, Access::Allowed);
                s.current = None;
                s.answered = true;
            }
        }
        s.generation = alerts.generation;
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only the latest read since the prompt answer can change access",
            "□ ∀ i ∈ reads: accepts(i) ⇔ current = i",
            |_, s: &State| {
                s.reads.iter().enumerate().all(|(i, &source)| {
                    let mut alerts = s.alerts();
                    alerts.update_access(source, Access::Denied) == (s.current == Some(i))
                        && alerts.prompt.pending != s.answered
                })
            },
        )]
    }
}

#[test]
fn permission_refreshes() {
    check(&Permission);
}
