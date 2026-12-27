//! What the UI hears of the sync service, and when what failed without a
//! connection is tried again, in every order in which its states and the end of
//! the wait can come; and when a failing sync is tried again, in every order of
//! failures, pauses and clicks.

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
    /// The time since what failed was tried again last, up to [`HOLD`].
    since_tried: u8,
    /// The last step had it tried again.
    tried: bool,
    /// The service has been down since then, so something may have failed.
    missed: bool,
    /// It was tried again too soon while the service went back and forth.
    stormed: bool,
    /// What the UI has heard last, and whether it heard that twice in a row.
    shown: Option<SyncState>,
    repeated: bool,
    changes: u8,
}

#[derive(Clone, Debug)]
enum Action {
    Service(SyncState),
    /// Time passes while a wait is on, or what failed was tried again just now.
    Tick,
}

impl State {
    fn hear(&mut self, state: Option<SyncState>) {
        if let Some(state) = state {
            self.repeated |= self.shown.as_ref() == Some(&state);
            self.shown = Some(state);
        }
    }

    /// What failed is tried again; the UI has yet to hear of the state that is the reason.
    fn try_again(&mut self) {
        self.stormed |= self.shown == Some(SyncState::Offline) && self.since_tried < HOLD;
        (self.since_tried, self.tried, self.missed) = (0, true, false);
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
            since_tried: HOLD,
            tried: false,
            missed: false,
            stormed: false,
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
        if (state.steady.holding && state.timer.is_some()) || state.since_tried < HOLD {
            actions.push(Action::Tick);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Tick)
    }

    fn apply(&self, state: &mut State, action: &Action) {
        state.tried = false;
        match action {
            Action::Service(next) => {
                state.changes += 1;
                if *next != SyncState::Running || state.service != SyncState::Running {
                    state.running_for = 0;
                }
                state.missed |= *next != SyncState::Running;
                state.service = next.clone();
                let lately = state.since_tried < HOLD;
                let entered = state.steady.entered(next.clone(), lately);
                if entered.start_hold {
                    state.timer = Some(HOLD);
                }
                if entered.connected {
                    state.try_again();
                }
                state.hear(entered.report);
            }
            Action::Tick => {
                if state.service == SyncState::Running {
                    state.running_for = (state.running_for + 1).min(HOLD);
                }
                state.since_tried = (state.since_tried + 1).min(HOLD);
                state.timer = state.timer.map(|left| left - 1).filter(|&left| left > 0);
                if state.timer.is_none() {
                    let report = state.steady.held();
                    if report.is_some() {
                        state.try_again();
                    }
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
            Rule::step(
                "what failed is tried again as soon as the service runs",
                "□ (service(Running) ∧ service ≠ Running ∧ since_tried = HOLD ⇒ tried′)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Service(SyncState::Running))
                        || before.service == SyncState::Running
                        || before.since_tried < HOLD
                        || after.tried
                },
            ),
            Rule::always(
                "a sync that goes back and forth has it tried at most once in a hold",
                "□ (tried′ ∧ shown = Offline ⇒ since_tried = HOLD)",
                |_, s: &State| !s.stormed,
            ),
            Rule::settled(
                "nothing that failed is forgotten once the service runs",
                "◇□ (service = Running ⇒ ¬missed)",
                |_, s: &State| s.service != SyncState::Running || !s.missed,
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

/// How often the sync is started or stopped by somebody, and how often it
/// fails.
const COMMANDS: u8 = 3;
const FAILURES: u8 = 5;

struct Retry;

#[derive(Clone, Debug)]
struct Sync {
    pacer: Pacer,
    /// The service is started, running or offline.
    on: bool,
    /// Somebody started it and nobody has stopped it since.
    asked_for: bool,
    /// The pause that is on, and the pauses of the failures in a row.
    pause: Option<Duration>,
    pauses: Vec<Option<Duration>>,
    commands: u8,
    failures: u8,
}

#[derive(Clone, Debug)]
enum Step {
    Start,
    Stop,
    /// The device wakes up.
    Wake,
    /// The service goes offline, after a long run or a short one.
    Fails(bool),
    PauseEnds,
}

impl Model for Retry {
    type State = Sync;
    type Action = Step;

    fn start(&self) -> Sync {
        Sync {
            pacer: Pacer::default(),
            on: false,
            asked_for: false,
            pause: None,
            pauses: Vec::new(),
            commands: 0,
            failures: 0,
        }
    }

    fn actions(&self, state: &Sync) -> Vec<Step> {
        let mut actions = Vec::new();
        if state.commands < COMMANDS {
            actions.extend([Step::Start, Step::Stop, Step::Wake]);
        }
        if state.on && state.failures < FAILURES {
            actions.extend([Step::Fails(false), Step::Fails(true)]);
        }
        // The timer may still go off after somebody else took over.
        if state.pause.is_some() {
            actions.push(Step::PauseEnds);
        }
        actions
    }

    fn must_happen(&self, action: &Step) -> bool {
        matches!(action, Step::PauseEnds)
    }

    fn apply(&self, state: &mut Sync, action: &Step) {
        match action {
            Step::Start => {
                state.commands += 1;
                state.pacer.start();
                (state.on, state.asked_for) = (true, true);
                state.pauses.clear();
            }
            Step::Stop => {
                state.commands += 1;
                state.pacer.stop();
                (state.on, state.asked_for) = (false, false);
                state.pauses.clear();
            }
            Step::Wake => {
                state.commands += 1;
                if state.pacer.woke() {
                    state.on = true;
                    state.pauses.clear();
                }
            }
            Step::Fails(after_a_long_run) => {
                state.failures += 1;
                if *after_a_long_run {
                    state.pauses.clear();
                }
                let ran = if *after_a_long_run {
                    STABLE_RUN
                } else {
                    Duration::ZERO
                };
                let pause = state.pacer.offline(ran);
                state.pauses.push(pause);
                if pause.is_some() {
                    (state.on, state.pause) = (false, pause);
                }
            }
            Step::PauseEnds => {
                state.pause = None;
                state.on |= state.pacer.pause_ended();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a stopped sync stays stopped",
                "□ (on ⇒ asked_for)",
                |_, s: &Sync| !s.on || s.asked_for,
            ),
            Rule::settled(
                "a sync that was asked for is running again in the end",
                "◇□ (asked_for ⇒ on)",
                |_, s: &Sync| !s.asked_for || s.on,
            ),
            Rule::step(
                "waking starts a sync that was asked for at once, also in a pause",
                "□ (wake ∧ asked_for ⇒ on′)",
                |_, before: &Sync, step: &Step, after: &Sync| {
                    !matches!(step, Step::Wake) || !before.asked_for || after.on
                },
            ),
            Rule::always(
                "only the first failure in a row is retried at once",
                "□ ∀ i > 0: pauses[i] ≠ ∅",
                |_, s: &Sync| s.pauses.iter().skip(1).all(Option::is_some),
            ),
            Rule::always(
                "the first failure is retried at once",
                "□ (pauses ≠ [] ⇒ pauses[0] = ∅)",
                |_, s: &Sync| s.pauses.first().is_none_or(Option::is_none),
            ),
            Rule::always(
                "the pauses grow",
                "□ ∀ i: pauses[i] < pauses[i+1]",
                |_, s: &Sync| {
                    s.pauses
                        .windows(2)
                        .all(|two| two[0].is_none() || two[0] < two[1])
                },
            ),
            Rule::possible(
                "a sync that keeps failing gets to a long pause",
                "∃◇ pause ≥ 4s",
                |_, s: &Sync| s.pause >= Some(Duration::from_secs(4)),
            ),
        ]
    }
}

#[test]
fn a_failing_sync_is_paced_and_never_restarted_once_stopped() {
    check(&Retry);
}
