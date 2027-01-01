//! A finger that drags, lifts and leaves momentum behind, with the keyboard coming and going, in
//! every order.

use diddy_spec::{Model, Rule, check};

use super::*;

const EVENTS: u8 = 6;
/// Two of these in one direction are far enough.
const STEP: f32 = FAR / 2.;

struct Screen(Way);

#[derive(Clone, Debug, Default)]
struct State {
    finger_on: LetGo,
    keyboard: bool,
    finger: bool,
    momentum: bool,
    events: u8,
    /// The finger came down on what listens, with the keyboard up.
    began_well: bool,
    /// Whether the first movement of this finger was to the side; `None` before it moved.
    sideways: Option<bool>,
    /// How often this finger put the keyboard away.
    answers: u8,
    /// It did so for a finger that began elsewhere or without a keyboard.
    unasked: bool,
    /// It did so after the finger was lifted.
    late: bool,
    /// It did so for a finger that started to the side.
    from_the_side: bool,
}

#[derive(Clone, Copy, Debug)]
enum Toward {
    Down,
    Up,
    Left,
    Right,
}

const TOWARD: [Toward; 4] = [Toward::Down, Toward::Up, Toward::Left, Toward::Right];

impl Toward {
    fn by(self) -> (f32, f32) {
        match self {
            Self::Down => (0., STEP),
            Self::Up => (0., -STEP),
            Self::Left => (-STEP, 0.),
            Self::Right => (STEP, 0.),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// A finger comes down, on what listens or beside it.
    Touch(bool),
    Move(Toward),
    Lift,
    Cancel,
    /// The momentum a lifted finger left behind moves on.
    Coast(Toward),
    /// The keyboard comes or goes.
    Keyboard,
}

impl State {
    fn send(&mut self, phase: TouchPhase, by: (f32, f32), on_it: Option<Way>) {
        if self.finger_on.step(phase, by, on_it, self.keyboard) {
            self.answers += 1;
            self.unasked |= !self.began_well;
            self.late |= !self.finger;
            self.from_the_side |= self.sideways == Some(true);
        }
    }
}

impl Model for Screen {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Keyboard];
        let more = s.events < EVENTS;
        if s.finger {
            if more {
                actions.extend(TOWARD.map(Action::Move));
            }
            actions.extend([Action::Lift, Action::Cancel]);
        } else if more {
            actions.extend([Action::Touch(true), Action::Touch(false)]);
            if s.momentum {
                actions.extend(TOWARD.map(Action::Coast));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Lift)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Touch(on_it) => {
                s.events += 1;
                // It catches the momentum, which ends first.
                if std::mem::take(&mut s.momentum) {
                    s.send(TouchPhase::Ended, (0., 0.), None);
                }
                s.finger = true;
                s.began_well = on_it && s.keyboard;
                s.sideways = None;
                s.answers = 0;
                s.send(TouchPhase::Started, (0., 0.), on_it.then_some(self.0));
            }
            Action::Move(toward) => {
                s.events += 1;
                let sideways = matches!(toward, Toward::Left | Toward::Right);
                s.sideways.get_or_insert(sideways);
                s.send(TouchPhase::Moved, toward.by(), None);
            }
            Action::Lift => {
                s.finger = false;
                s.momentum = true;
                s.send(TouchPhase::Ended, (0., 0.), None);
            }
            Action::Cancel => {
                s.finger = false;
                s.send(TouchPhase::Cancelled, (0., 0.), None);
            }
            Action::Coast(toward) => {
                s.events += 1;
                s.send(TouchPhase::Moved, toward.by(), None);
            }
            Action::Keyboard => s.keyboard = !s.keyboard,
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only a finger that began on it with the keyboard up puts it away",
                "□ (put away ⇒ began on it with the keyboard up)",
                |_, s: &State| !s.unasked,
            ),
            Rule::always("once in a drag", "□ (answers ≤ 1)", |_, s: &State| {
                s.answers <= 1
            }),
            Rule::always(
                "never after the lift",
                "□ (put away ⇒ finger)",
                |_, s: &State| !s.late,
            ),
            Rule::always(
                "a swipe to the side leaves the keyboard",
                "□ (put away ⇒ first movement not sideways)",
                |_, s: &State| !s.from_the_side,
            ),
            Rule::possible(
                "a drag puts the keyboard away",
                "∃◇ (put away)",
                |_, s: &State| s.answers > 0,
            ),
        ]
    }
}

#[test]
fn only_a_drag_over_it_puts_the_keyboard_away() {
    check(&Screen(Way::Down));
    check(&Screen(Way::Any));
}
