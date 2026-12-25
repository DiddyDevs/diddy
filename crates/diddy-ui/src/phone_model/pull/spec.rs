//! A sheet that is pulled, thrown, caught again and closed by its button, in every order.

use std::time::Duration;

use diddy_spec::{Model, Rule, check};

use super::*;

const STEPS: u8 = 6;

struct Sheet;

#[derive(Clone, Debug)]
struct State {
    pull: Pull,
    /// A finger is on the screen.
    finger: bool,
    steps: u8,
    /// How often its owner was told to close it.
    closed: u8,
    /// It was pressed or thrown away.
    left: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Touch,
    /// So many pixels down.
    Move(i16),
    /// Lifted after a rest, so that only the place counts.
    Lift,
    Button,
    /// Frames until nothing moves any more.
    Frames,
}

fn start() -> Instant {
    static NOW: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *NOW.get_or_init(Instant::now)
}

fn step(phase: TouchPhase, down: f32) -> Step {
    Step {
        phase,
        down,
        at_start: true,
        closes: true,
    }
}

impl Model for Sheet {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut pull = Pull::default();
        pull.set_height(400.);
        State {
            pull,
            finger: false,
            steps: 0,
            closed: 0,
            left: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        let under_a_finger = s.pull.pulled.is_some();
        if !under_a_finger && (s.pull.slide.is_moving() || (s.pull.closing && !s.pull.closed)) {
            actions.push(Action::Frames);
        }
        // Its owner has taken it away once it was told.
        if s.closed == 0 && s.steps < STEPS {
            if s.finger {
                actions.extend([Action::Move(200), Action::Move(-300)]);
            } else {
                actions.push(Action::Touch);
            }
            actions.push(Action::Button);
        }
        if s.finger {
            actions.push(Action::Lift);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Frames | Action::Lift)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Touch => {
                s.steps += 1;
                s.finger = true;
                s.pull.step(step(TouchPhase::Started, 0.), start());
            }
            Action::Move(down) => {
                s.steps += 1;
                s.pull.step(step(TouchPhase::Moved, down.into()), start());
            }
            Action::Lift => {
                s.finger = false;
                let rested = start() + Duration::from_secs(1);
                let far = s.pull.pulled.is_some_and(|pulled| pulled > FAR * 400.);
                s.left |= far;
                s.pull.step(step(TouchPhase::Ended, 0.), rested);
            }
            Action::Button => {
                s.steps += 1;
                s.left = true;
                s.pull.close();
            }
            Action::Frames => {
                s.pull.frame(start(), true);
                s.closed += u8::from(s.pull.take_closed());
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "what was pressed or pulled away is closed, and nothing else",
                "◇□ (closed ⇔ left)",
                |_, s: &State| (s.closed > 0) == s.left,
            ),
            Rule::always(
                "its owner closes it once",
                "□ (closed ≤ 1)",
                |_, s: &State| s.closed <= 1,
            ),
            Rule::always(
                "it is closed when it is out of sight",
                "□ (closed ⇒ down = all the way)",
                |_, s: &State| s.closed == 0 || s.pull.slide.at() == 1.,
            ),
            Rule::settled(
                "one that stays is all the way up",
                "◇□ (¬left ⇒ down = 0)",
                |_, s: &State| s.left || (s.pull.slide.at() == 0. && s.pull.pulled.is_none()),
            ),
            Rule::possible(
                "a finger can close it",
                "∃◇ (closed ∧ pulled away)",
                |_, s: &State| s.closed > 0,
            ),
        ]
    }
}

#[test]
fn a_sheet_closes_once_and_only_when_it_was_meant_to() {
    check(&Sheet);
}
