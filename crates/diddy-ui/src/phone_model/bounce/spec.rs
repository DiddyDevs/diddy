//! A short list that is pulled, thrown and caught at both ends, in every order.

use diddy_spec::{Model, Rule, check};

use super::*;

const STEPS: u8 = 7;
/// How far the list can scroll in all.
const LENGTH: i16 = 100;

struct List;

#[derive(Clone, Debug)]
struct State {
    bounce: Bounce,
    finger: bool,
    /// How far it is scrolled down from its start.
    scrolled: i16,
    steps: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Touch,
    /// The finger or its momentum, so many pixels down.
    Move(i16),
    Lift,
    Frames,
}

fn start() -> Instant {
    static NOW: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *NOW.get_or_init(Instant::now)
}

fn room(s: &State) -> Room {
    Room {
        up: s.scrolled.into(),
        down: (LENGTH - s.scrolled).into(),
    }
}

impl Model for List {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut bounce = Bounce::default();
        bounce.set_height(400.);
        State {
            bounce,
            finger: false,
            scrolled: 0,
            steps: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.finger {
            actions.push(Action::Lift);
        } else if s.bounce.slide.is_moving() {
            actions.push(Action::Frames);
        }
        if s.steps < STEPS {
            if !s.finger {
                actions.push(Action::Touch);
            }
            actions.extend([Action::Move(100), Action::Move(-100)]);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Frames | Action::Lift)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let room = room(s);
        match *action {
            Action::Touch => {
                s.steps += 1;
                s.finger = true;
                s.bounce.step(TouchPhase::Started, 0., room, start());
            }
            Action::Move(down) => {
                s.steps += 1;
                let taken = s.bounce.step(TouchPhase::Moved, down.into(), room, start());
                if !taken {
                    s.scrolled = (s.scrolled - down).clamp(0, LENGTH);
                }
            }
            Action::Lift => {
                s.finger = false;
                s.bounce.step(TouchPhase::Ended, 0., room, start());
            }
            Action::Frames => {
                s.bounce.frame(start(), true);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "a list nobody touches is in its place",
                "◇□ (offset = 0)",
                |_, s: &State| s.bounce.slide.at() == 0. && s.bounce.pulled == 0.,
            ),
            Rule::always(
                "it only leaves its place at an end",
                "□ (pulled > 0 ⇒ start) ∧ (pulled < 0 ⇒ end)",
                |_, s: &State| {
                    (s.bounce.pulled <= 0. || s.scrolled == 0)
                        && (s.bounce.pulled >= 0. || s.scrolled == LENGTH)
                },
            ),
            Rule::possible("one can scroll to its end", "∃◇ end", |_, s: &State| {
                s.scrolled == LENGTH
            }),
        ]
    }
}

#[test]
fn a_list_gives_way_at_its_ends_and_comes_back() {
    check(&List);
}
