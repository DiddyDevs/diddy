//! A finger that pans, lifts and leaves momentum behind, while layers come and go, in every order.

use diddy_spec::{Model, Rule, check};

use super::*;

const EVENTS: u8 = 7;
const CHANGES: u8 = 2;

struct Screen;

#[derive(Clone, Debug, Default)]
struct State {
    pan: Pan,
    layers: u64,
    /// The layers when the finger last began.
    touched: u64,
    finger: bool,
    momentum: bool,
    events: u8,
    /// A move went on to something the finger did not touch.
    strayed: bool,
    /// A move was kept from what the finger touched, with nothing in between.
    lost: bool,
    unheard_end: bool,
    /// Momentum arrived.
    coasted: bool,
    /// Momentum was kept back.
    cut: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Touch,
    Move,
    /// Lifted at rest.
    Lift,
    Fling,
    Coast,
    /// The momentum runs out.
    Stop,
    Cancel,
    /// Something is laid over the screen or goes away.
    Layer,
}

impl State {
    fn send(&mut self, phase: TouchPhase) {
        let heard = self.pan.step(phase, self.layers);
        match phase {
            TouchPhase::Started => self.lost |= !heard,
            TouchPhase::Moved => {
                let same = self.layers == self.touched;
                self.strayed |= heard && !same;
                self.lost |= !heard && same;
                self.coasted |= heard && !self.finger;
                self.cut |= !heard && !self.finger;
            }
            TouchPhase::Ended | TouchPhase::Cancelled => self.unheard_end |= !heard,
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
        let mut actions = Vec::new();
        if s.layers < u64::from(CHANGES) {
            actions.push(Action::Layer);
        }
        if s.finger {
            if s.events < EVENTS {
                actions.push(Action::Move);
            }
            actions.extend([Action::Lift, Action::Fling, Action::Cancel]);
        } else {
            if s.events < EVENTS {
                actions.push(Action::Touch);
                if s.momentum {
                    actions.push(Action::Coast);
                }
            }
            if s.momentum {
                actions.push(Action::Stop);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Lift | Action::Stop)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Touch => {
                s.events += 1;
                // It catches the momentum, which ends first.
                if std::mem::take(&mut s.momentum) {
                    s.send(TouchPhase::Ended);
                }
                s.finger = true;
                s.touched = s.layers;
                s.send(TouchPhase::Started);
            }
            Action::Move => {
                s.events += 1;
                s.send(TouchPhase::Moved);
            }
            Action::Lift | Action::Fling => {
                s.finger = false;
                s.momentum = matches!(action, Action::Fling);
                s.send(TouchPhase::Ended);
            }
            Action::Coast => {
                s.events += 1;
                s.send(TouchPhase::Moved);
            }
            Action::Stop => {
                s.momentum = false;
                s.send(TouchPhase::Ended);
            }
            Action::Cancel => {
                s.finger = false;
                s.send(TouchPhase::Cancelled);
            }
            Action::Layer => s.layers += 1,
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "what a finger moves is what it touched",
                "□ (move heard ⇒ layers = touched)",
                |_, s: &State| !s.strayed,
            ),
            Rule::always(
                "a pan nobody interferes with arrives whole",
                "□ (layers = touched ⇒ heard)",
                |_, s: &State| !s.lost,
            ),
            Rule::always(
                "the end is always heard",
                "□ (ended ∨ cancelled ⇒ heard)",
                |_, s: &State| !s.unheard_end,
            ),
            Rule::possible(
                "momentum arrives",
                "∃◇ (momentum heard)",
                |_, s: &State| s.coasted,
            ),
            Rule::possible(
                "momentum is kept back",
                "∃◇ (momentum not heard)",
                |_, s: &State| s.cut,
            ),
        ]
    }
}

#[test]
fn a_pan_stays_with_what_it_began_on() {
    check(&Screen);
}
