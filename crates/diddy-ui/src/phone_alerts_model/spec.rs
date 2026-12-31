use super::{Access, Moment, Prompt};
use diddy_spec::{Model, Rule, check};

struct Activation;

#[derive(Clone, Debug, Default)]
struct State {
    prompt: Prompt,
    focused: bool,
    started: bool,
}

#[derive(Clone, Debug)]
enum Action {
    Activate,
    Leave,
    Delay,
}

impl Model for Activation {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = vec![Action::Activate, Action::Leave];
        if state.prompt.pending {
            actions.push(Action::Delay);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, state: &mut State, action: &Action) {
        let ready = Moment {
            signed_in: true,
            chats_listed: true,
            in_front: true,
        };
        match action {
            Action::Activate => {
                state.focused = true;
                state.started = state.prompt.consider(Access::NotAsked, true, ready);
            }
            Action::Leave => state.focused = false,
            Action::Delay => {
                state.prompt.after_delay(
                    true,
                    Moment {
                        in_front: state.focused,
                        ..ready
                    },
                );
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "activation starts exactly one eligible prompt",
                "□ (activate ⇒ pending′ ∧ (started′ ⇔ ¬pending))",
                |_, before: &State, action, after: &State| {
                    !matches!(action, Action::Activate)
                        || (after.prompt.pending && after.started != before.prompt.pending)
                },
            ),
            Rule::step(
                "the delay releases a background prompt",
                "□ (delay ⇒ (pending′ ⇔ focused))",
                |_, before: &State, action, after: &State| {
                    !matches!(action, Action::Delay) || after.prompt.pending == before.focused
                },
            ),
        ]
    }
}

#[test]
fn foreground_changes_during_the_permission_delay() {
    check(&Activation);
}
