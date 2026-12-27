//! Two views with a moving picture each, in every order in which timers can ring late, time can
//! pass and other things can draw the views.

use diddy_spec::{Model, Rule, check};

use super::*;

const END_MS: u64 = 60;
const STEP_MS: u64 = 10;
/// How long a frame lasts in each view, and how late it may turn.
const PICTURES: [(u64, u64); 2] = [(30, 10), (20, 0)];

struct Views;

#[derive(Clone, Debug)]
struct State {
    now: u64,
    wakes: Wakes<usize, ()>,
    /// The timers that were set and have not rung.
    timers: Vec<u64>,
    /// The view was asked to draw.
    dirty: [bool; 2],
    /// When the frame shown is over.
    over: [u64; 2],
    /// One timer had both drawn.
    together: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Draw(usize),
    /// Something else in the view has changed.
    Change(usize),
    /// The timer that was set for then.
    Ring(u64),
    Tick,
}

impl State {
    fn until(&self, view: usize) -> u64 {
        self.over[view] + PICTURES[view].1
    }
}

impl Model for Views {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            now: 0,
            wakes: Wakes::default(),
            timers: Vec::new(),
            dirty: [true; 2],
            over: PICTURES.map(|(lasts, _)| lasts),
            together: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for view in 0..PICTURES.len() {
            if s.dirty[view] {
                actions.push(Action::Draw(view));
            } else if s.now < END_MS {
                actions.push(Action::Change(view));
            }
        }
        // What is drawn is drawn before time passes.
        if s.now < END_MS && s.dirty == [false; 2] {
            actions.push(Action::Tick);
        }
        let due = s.timers.iter().filter(|at| **at <= s.now);
        actions.extend(due.map(|at| Action::Ring(*at)));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Change(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Draw(view) => {
                s.dirty[view] = false;
                // The clock of the search ends; the pictures would not.
                if s.now >= END_MS {
                    return;
                }
                let (lasts, slack) = PICTURES[view];
                if s.over[view] <= s.now {
                    s.over[view] = s.now + lasts;
                }
                s.timers.extend(s.wakes.ask(view, (), s.over[view], slack));
            }
            Action::Change(view) => s.dirty[view] = true,
            Action::Ring(at) => {
                s.timers.retain(|timer| *timer != at);
                let views = s.wakes.ring(at, s.now);
                s.together |= views.len() == PICTURES.len();
                for view in views {
                    s.dirty[view] = true;
                }
                s.timers.extend(s.wakes.next_timer());
            }
            Action::Tick => s.now += STEP_MS,
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "every picture has a timer that rings in time",
                "□ (¬dirty ⇒ ∃ timer: timer ≤ over + slack)",
                |_, s: &State| {
                    (0..PICTURES.len()).all(|view| {
                        let in_time = |at: &u64| *at <= s.until(view);
                        s.dirty[view] || s.now >= END_MS || s.timers.iter().any(in_time)
                    })
                },
            ),
            Rule::step(
                "no view is drawn before its picture is over",
                "□ (ring ∧ dirty′ ⇒ dirty ∨ over ≤ now)",
                |_, s: &State, action, t: &State| {
                    let mut views = 0..PICTURES.len();
                    !matches!(action, Action::Ring(_))
                        || views
                            .all(|view| !t.dirty[view] || s.dirty[view] || s.over[view] <= s.now)
                },
            ),
            Rule::step(
                "whatever is over turns in the same draw",
                "□ (ring draws one ⇒ ∀ over ≤ now: dirty′)",
                |_, s: &State, action, t: &State| {
                    let mut views = 0..PICTURES.len();
                    !matches!(action, Action::Ring(_))
                        || s.dirty == t.dirty
                        || views.all(|view| t.dirty[view] || s.over[view] > s.now)
                },
            ),
            Rule::possible("one draw serves both", "∃◇ together", |_, s: &State| {
                s.together
            }),
        ]
    }
}

#[test]
fn every_picture_turns_in_time_in_every_order() {
    check(&Views);
}
