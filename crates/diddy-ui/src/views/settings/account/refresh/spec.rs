use diddy_spec::{Model, Rule, check};

use super::*;

struct Account;

#[derive(Clone, Debug, Default)]
struct State {
    loads: Refreshes,
    issued: Vec<Request>,
    edits: u64,
    edited_since_start: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Refresh,
    Edit,
}

impl Model for Account {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.issued.len() < 3 {
            actions.push(Action::Refresh);
        }
        if s.edits < 2 {
            actions.push(Action::Edit);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Refresh => {
                s.issued.push(s.loads.begin(s.edits));
                s.edited_since_start = false;
            }
            Action::Edit => {
                s.edits += 1;
                s.edited_since_start = true;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only the latest account refresh may populate an untouched name",
            "□ ∀ i ∈ issued: update(i) = if i ≠ latest then Ignore else if edited then KeepDraft else IncludeName",
            |_, s: &State| {
                s.issued.iter().rev().enumerate().all(|(age, &request)| {
                    let expected = if age > 0 {
                        Update::Ignore
                    } else if s.edited_since_start {
                        Update::KeepDraft
                    } else {
                        Update::IncludeName
                    };
                    s.loads.update(request, s.edits) == expected
                })
            },
        )]
    }
}

#[test]
fn account_refresh_replies() {
    check(&Account);
}
