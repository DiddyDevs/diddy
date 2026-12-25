//! Pictures that are flicked aside and put away while others come in, in every order.

use std::time::Duration;

use diddy_spec::{Model, Rule, check};

use super::*;

const STEPS: u8 = 7;
const PICTURES: u8 = 3;

struct Pictures;

#[derive(Clone, Debug)]
struct State {
    flick: Flick,
    finger: bool,
    steps: u8,
    /// The picture on screen.
    at: u8,
    /// How often one was let go of far enough, less those that were shown.
    owed: i8,
    closed: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Touch,
    Move(i16, i16),
    Lift,
    /// The system takes the touch, as for a swipe from the edge.
    Cancel,
    Frames,
}

fn start() -> Instant {
    static NOW: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *NOW.get_or_init(Instant::now)
}

fn beside(at: u8) -> Beside {
    Beside {
        previous: at > 0,
        next: at + 1 < PICTURES,
    }
}

impl Model for Pictures {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut flick = Flick::default();
        flick.set_size((400., 800.));
        State {
            flick,
            finger: false,
            steps: 0,
            at: 1,
            owed: 0,
            closed: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.closed > 0 {
            return actions;
        }
        if s.flick.aside.is_moving() || s.flick.down.is_moving() || s.flick.is_leaving() {
            actions.push(Action::Frames);
        }
        if s.finger {
            actions.extend([Action::Lift, Action::Cancel]);
        }
        if s.steps < STEPS {
            if s.finger {
                actions.extend([
                    Action::Move(-250, 0),
                    Action::Move(250, 0),
                    Action::Move(0, 300),
                ]);
            } else {
                actions.push(Action::Touch);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Frames | Action::Lift)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let beside = beside(s.at);
        match *action {
            Action::Touch => {
                s.steps += 1;
                s.finger = true;
                s.flick.step(TouchPhase::Started, (0., 0.), beside, start());
            }
            Action::Move(x, y) => {
                s.steps += 1;
                let by = (x.into(), y.into());
                s.flick.step(TouchPhase::Moved, by, beside, start());
            }
            Action::Lift | Action::Cancel => {
                s.finger = false;
                let leaving = s.flick.is_leaving();
                let phase = match action {
                    Action::Lift => TouchPhase::Ended,
                    _ => TouchPhase::Cancelled,
                };
                let rested = start() + Duration::from_secs(1);
                s.flick.step(phase, (0., 0.), beside, rested);
                s.owed += i8::from(!leaving && s.flick.is_leaving());
            }
            Action::Frames => {
                s.flick.frame(start(), true);
                match s.flick.take() {
                    Some(Flicked::Next) => s.at += 1,
                    Some(Flicked::Previous) => s.at = s.at.wrapping_sub(1),
                    Some(Flicked::PutAway) => s.closed += 1,
                    None => return,
                }
                s.owed -= 1;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "it never goes past the first or the last picture",
                "□ (0 ≤ at < pictures)",
                |_, s: &State| s.at < PICTURES,
            ),
            Rule::settled(
                "every picture that was flicked away makes room for the next, once",
                "◇□ (owed = 0)",
                |_, s: &State| s.owed == 0,
            ),
            Rule::settled(
                "a picture that stays is in its place",
                "◇□ (closed ∨ place = 0)",
                |_, s: &State| {
                    s.closed > 0 || (s.flick.aside.at() == 0. && s.flick.down.at() == 0.)
                },
            ),
            Rule::possible(
                "one can go to the last picture",
                "∃◇ (at = last)",
                |_, s: &State| s.at == PICTURES - 1,
            ),
            Rule::possible("one can put it away", "∃◇ closed", |_, s: &State| {
                s.closed > 0
            }),
        ]
    }
}

#[test]
fn pictures_come_one_after_the_other_and_end_in_their_place() {
    check(&Pictures);
}
