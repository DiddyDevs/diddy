//! Loading and unloading a plugin that only has something to do in a call, in every order in
//! which calls start and end, events arrive, the plugin crashes and the timer fires.

use diddy_spec::{Model, Rule, check};

use super::*;

struct Calls {
    resident: bool,
}

#[derive(Clone, Debug)]
struct State {
    in_call: bool,
    life: Life,
    /// The instance itself: whether it heard that the current call started. `None`: not loaded.
    instance: Option<bool>,
    /// The application's timer to unload.
    timer: bool,
    calls: u8,
    events: u8,
    crashes: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    CallStarts,
    CallEnds,
    /// Something for the plugin outside a call, for example a message to read.
    Event,
    Crash,
    TimerFires,
}

impl State {
    fn load(&mut self) {
        if self.instance.is_none() {
            self.instance = Some(false);
            self.life.started();
        }
    }

    /// `PluginManager::sync_call`
    fn sync_call(&mut self) {
        if self.in_call && !self.life.told_call() {
            self.load();
            self.instance = Some(true);
            self.life.call_started();
        }
    }

    /// The application after every event it delivered.
    fn arm(&mut self, resident: bool) {
        self.timer = self.life.idle(resident, self.in_call);
    }
}

impl Model for Calls {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            in_call: false,
            life: Life::default(),
            instance: None,
            timer: false,
            calls: 0,
            events: 0,
            crashes: 0,
        };
        if self.resident {
            state.load();
        }
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.in_call {
            actions.push(Action::CallEnds);
        } else if s.calls < 3 {
            actions.push(Action::CallStarts);
        }
        if s.events < 3 {
            actions.push(Action::Event);
        }
        if s.crashes < 2 && s.instance.is_some() {
            actions.push(Action::Crash);
        }
        if s.timer {
            actions.push(Action::TimerFires);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        *action == Action::TimerFires
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::CallStarts => {
                s.calls += 1;
                s.in_call = true;
                s.sync_call();
            }
            Action::CallEnds => {
                if s.life.told_call() {
                    s.instance = Some(false);
                }
                s.life.call_ended();
                s.in_call = false;
            }
            Action::Event => {
                s.events += 1;
                s.sync_call();
                s.load();
            }
            Action::Crash => {
                s.crashes += 1;
                s.instance = None;
                s.life.stopped();
            }
            Action::TimerFires => {
                s.timer = false;
                if s.life.idle(self.resident, s.in_call) {
                    s.instance = None;
                    s.life.stopped();
                }
                return;
            }
        }
        s.arm(self.resident);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the manager knows what the instance knows",
                "□ (told = heard)",
                |_, s: &State| s.life.told_call() == (s.instance == Some(true)),
            ),
            Rule::step(
                "a call keeps its plugin",
                "□ (timer ∧ call ⇒ loaded′ = loaded)",
                |_, s: &State, a, after: &State| {
                    *a != Action::TimerFires || !s.in_call || after.instance == s.instance
                },
            ),
            Rule::step(
                "a plugin with commands stays",
                "□ (timer ∧ resident ⇒ loaded′ = loaded)",
                |m: &Calls, s: &State, a, after: &State| {
                    *a != Action::TimerFires || !m.resident || after.instance == s.instance
                },
            ),
            Rule::step(
                "a call that starts reaches the plugin",
                "□ (start ⇒ heard′)",
                |_, _, a, after: &State| *a != Action::CallStarts || after.instance == Some(true),
            ),
            Rule::settled(
                "after the last call nothing stays loaded",
                "◇□ (¬call ∧ ¬resident ⇒ ¬loaded)",
                |m: &Calls, s: &State| s.in_call || m.resident || s.instance.is_none(),
            ),
        ]
    }
}

#[test]
fn a_plugin_is_loaded_for_calls_only() {
    check(&Calls { resident: false });
}

#[test]
fn a_plugin_with_commands_stays_loaded() {
    check(&Calls { resident: true });
}
