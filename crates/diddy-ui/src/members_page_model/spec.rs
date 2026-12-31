//! Two unbans, with each refresh able to succeed or fail in either order.

use diddy_spec::{Model, Rule, check};

use super::MemberLoads;

struct Unbans;

#[derive(Clone, Debug, Default)]
struct State {
    loads: MemberLoads,
    requests: Vec<Option<u64>>,
    correct: bool,
}

#[derive(Clone, Debug)]
enum Action {
    Unban,
    Reply(usize, Result<(), ()>),
}

impl Model for Unbans {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            correct: true,
            ..State::default()
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.requests.len() < 2 {
            actions.push(Action::Unban);
        }
        for (i, request) in state.requests.iter().enumerate() {
            if request.is_some() {
                actions.push(Action::Reply(i, Ok(())));
                actions.push(Action::Reply(i, Err(())));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Reply(..))
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Unban => {
                let request = state.loads.begin(true);
                state.correct &= request.is_some();
                state.requests.push(request);
            }
            Action::Reply(i, result) => {
                let generation = state.requests[i].take().expect("pending refresh");
                let latest = i + 1 == state.requests.len();
                state.correct &= state.loads.finish(generation, result) == latest.then_some(result);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::<Self>::always(
            "only the latest refresh settles the member list",
            "□ ((publish(i) ⇔ reply(i) ∧ i = latest) ∧ (loading ⇔ pending(latest)))",
            |_, state| {
                state.correct
                    && state.loads.loading == state.requests.last().is_some_and(Option::is_some)
            },
        )]
    }
}

#[test]
fn refreshes_after_unbans() {
    check(&Unbans);
}
