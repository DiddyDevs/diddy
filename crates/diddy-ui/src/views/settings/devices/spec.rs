//! Leave, reopen either device and receive the two logout replies in either order.
use diddy_spec::{Model, Rule, check};

use super::{Attempt, Completion, Deletion};

struct Logout;

#[derive(Clone, Debug, Default)]
struct State {
    deletion: Deletion,
    selected: Vec<String>,
    pending: Vec<(u8, Attempt)>,
    started: u8,
    active: Option<u8>,
    wrong_effect: bool,
}

#[derive(Clone, Debug, Copy)]
enum Action {
    OpenAndSubmit(&'static str),
    Leave,
    Reply(usize, Result<(), &'static str>),
}

impl Model for Logout {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !s.selected.is_empty() {
            actions.push(Action::Leave);
        } else if s.started < 2 {
            actions.extend(["A", "B"].map(Action::OpenAndSubmit));
        }
        for i in 0..s.pending.len() {
            actions.extend([Ok(()), Err("password"), Err("failure")].map(|r| Action::Reply(i, r)));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Reply(..))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::OpenAndSubmit(id) => {
                s.selected.push(id.into());
                s.started += 1;
                s.active = Some(s.started);
                s.pending.push((s.started, s.deletion.begin(&s.selected)));
            }
            Action::Leave => {
                s.selected.clear();
                s.active = None;
                s.deletion.cancel();
            }
            Action::Reply(i, result) => {
                let (number, attempt) = s.pending.remove(i);
                let device = s.selected.first().map(String::as_str);
                let effect = s.deletion.finish(&attempt, &s.selected, device, result);
                let expected = if s.active == Some(number) {
                    s.active = None;
                    match result {
                        Ok(()) => {
                            s.selected.clear();
                            Completion::Refresh { dismiss: true }
                        }
                        Err(err) => Completion::UpdateForm(err),
                    }
                } else if result.is_ok() {
                    Completion::ReloadList
                } else {
                    Completion::Ignore
                };
                s.wrong_effect |= effect != expected;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only the active logout can update or dismiss the form",
            "□ (effect = expected ∧ (busy ↔ active))",
            |_, s: &State| !s.wrong_effect && s.deletion.busy == s.active.is_some(),
        )]
    }
}

#[test]
fn logout_replies_belong_to_their_attempt() {
    check(&Logout);
}
