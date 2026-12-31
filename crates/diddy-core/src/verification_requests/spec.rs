use diddy_spec::{Model, Rule, check};

use super::*;

struct Watchers;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    AliceAgain,
    Bob,
    DismissAlice,
    FinishAlice,
}

use Action::*;

impl Model for Watchers {
    type State = Vec<Action>;
    type Action = Action;

    fn start(&self) -> Self::State {
        Vec::new()
    }

    fn actions(&self, history: &Self::State) -> Vec<Action> {
        [AliceAgain, Bob, DismissAlice, FinishAlice]
            .into_iter()
            .filter(|action| !history.contains(action))
            .collect()
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, history: &mut Self::State, action: &Action) {
        history.push(*action);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only the original watcher leaves on dismissal or completion",
            "□ (active = {first Alice until closed} ∪ {Bob if delivered} ∪ {second Alice if delivered after close})",
            |_, history: &Vec<Action>| {
                let mut requests = Requests::default();
                requests.track("alice", "shared", |id| id);
                let first = requests.active[0].0.clone();
                let mut closed = false;
                let mut replacement = false;
                for action in history {
                    match action {
                        AliceAgain => {
                            replacement = closed;
                            requests.track("alice", "shared", |id| id);
                        }
                        Bob => requests.track("bob", "shared", |id| id),
                        DismissAlice | FinishAlice => {
                            requests.remove(&first);
                            closed = true;
                        }
                    }
                }
                let active = |user: &str| {
                    requests
                        .active
                        .iter()
                        .filter(|(id, _)| id.other_user_id == user)
                        .count()
                };
                active("bob") == usize::from(history.contains(&Bob))
                    && active("alice") == usize::from(!closed || replacement)
                    && requests.get(&first).is_none() == closed
                    && requests
                        .active
                        .iter()
                        .all(|(id, _)| requests.get(id) == Some(id))
            },
        )]
    }
}

#[test]
fn shared_transaction_in_every_order() {
    check(&Watchers);
}
