//! What the UI hears of the sync service, in every order in which its states
//! and the end of the wait can come.

use diddy_spec::{Model, Rule, check};

use super::*;

/// How often the service changes its state.
const CHANGES: u8 = 6;
/// [`RUNNING_HOLD`], in the steps in which the model's time passes.
const HOLD: u8 = 2;

struct Watcher;

#[derive(Clone, Debug)]
struct State {
    steady: Steady,
    /// The last state of the service.
    service: SyncState,
    /// Since when it runs: the time that has passed, up to [`HOLD`].
    running_for: u8,
    /// What is left of the wait.
    timer: Option<u8>,
    /// What the UI has heard last, and whether it heard that twice in a row.
    shown: Option<SyncState>,
    repeated: bool,
    changes: u8,
}

#[derive(Clone, Debug)]
enum Action {
    Service(SyncState),
    /// Time passes while a wait is on.
    Tick,
}

impl State {
    fn hear(&mut self, state: Option<SyncState>) {
        if let Some(state) = state {
            self.repeated |= self.shown.as_ref() == Some(&state);
            self.shown = Some(state);
        }
    }
}

impl Model for Watcher {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            steady: Steady::default(),
            service: SyncState::Idle,
            running_for: 0,
            timer: None,
            shown: None,
            repeated: false,
            changes: 0,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.changes < CHANGES {
            actions.extend(
                [
                    SyncState::Idle,
                    SyncState::Running,
                    SyncState::Offline,
                    SyncState::Error("refused".to_owned()),
                ]
                .map(Action::Service),
            );
        }
        if state.steady.holding && state.timer.is_some() {
            actions.push(Action::Tick);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Tick)
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match action {
            Action::Service(next) => {
                state.changes += 1;
                if *next != SyncState::Running || state.service != SyncState::Running {
                    state.running_for = 0;
                }
                state.service = next.clone();
                let entered = state.steady.entered(next.clone());
                if entered.start_hold {
                    state.timer = Some(HOLD);
                }
                state.hear(entered.report);
            }
            Action::Tick => {
                if state.service == SyncState::Running {
                    state.running_for = (state.running_for + 1).min(HOLD);
                }
                state.timer = state.timer.map(|left| left - 1).filter(|&left| left > 0);
                if state.timer.is_none() {
                    let report = state.steady.held();
                    state.hear(report);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "what is reported at the end is the last state of the service",
                "◇□ shown = service",
                |_, s: &State| s.changes == 0 || s.shown.as_ref() == Some(&s.service),
            ),
            Rule::step(
                "Running after Offline is reported only when it held",
                "□ (shown = Offline ∧ shown′ = Running ⇒ running_for′ = HOLD)",
                |_, before: &State, _, after: &State| {
                    before.shown != Some(SyncState::Offline)
                        || after.shown != Some(SyncState::Running)
                        || after.running_for == HOLD
                },
            ),
            Rule::step(
                "every other state is reported at once",
                "□ (service(x) ∧ ¬(x = Running ∧ shown = Offline) ⇒ shown′ = x)",
                |_, before: &State, action: &Action, after: &State| match action {
                    Action::Service(next) => {
                        (*next == SyncState::Running && before.shown == Some(SyncState::Offline))
                            || after.shown.as_ref() == Some(next)
                    }
                    Action::Tick => true,
                },
            ),
            Rule::always(
                "no state is reported twice in a row",
                "□ ¬repeated",
                |_, s: &State| !s.repeated,
            ),
            Rule::possible(
                "it runs again after being offline",
                "∃◇ (shown = Running ∧ changes > 2)",
                |_, s: &State| s.changes > 2 && s.shown == Some(SyncState::Running),
            ),
        ]
    }
}

#[test]
fn the_ui_hears_a_steady_and_true_state() {
    check(&Watcher);
}
