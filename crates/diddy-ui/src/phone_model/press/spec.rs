//! Taps on views that are only drawn again when they are told to, in every order of fingers, timers
//! and frames.

use diddy_spec::{Model, Rule, check};
use gpui::{px, size};

use super::*;

const TOUCHES: u8 = 2;
const MOVES: u8 = 2;

/// Each has one mark. Those of `NEAR` and `MOVING` can be in the same place, and nobody ever
/// touches `ELSEWHERE`.
const NEAR: usize = 0;
const MOVING: usize = 1;
const ELSEWHERE: usize = 2;

struct Screen;

#[derive(Clone, Debug)]
struct View {
    /// The row its mark is in, and was in when it was drawn last.
    row: u8,
    drawn: u8,
    /// Drawn again with the next frame.
    due: bool,
    shows_light: bool,
}

#[derive(Clone, Debug)]
struct State {
    press: Press<usize>,
    views: [View; 3],
    finger: bool,
    /// What is still to come: for which touch, and whether it lights.
    timers: Vec<(u64, bool)>,
    /// A light of the touch before shows until there is one for this touch or none.
    lingers: bool,
    touches: u8,
    moves: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Touch(Option<usize>),
    Lift,
    /// The system took the touch over, or it became a long press.
    End,
    Scroll,
    /// The mark of `MOVING` moves to the row of `NEAR` or away from it.
    Move,
    Timer(usize),
    Frame,
}

fn place(row: u8) -> Place {
    (px(f32::from(row) * 44.), size(px(390.), px(44.)))
}

impl State {
    fn light(&mut self, turn: u64, lit: bool) {
        let before = self.press.lit;
        let views = self.press.light(turn, lit);
        self.redraw(views);
        if self.press.lit != before {
            self.lingers = false;
        }
    }

    fn redraw(&mut self, views: Vec<usize>) {
        for view in views {
            self.views[view].due = true;
        }
    }

    /// Whether `view` would show a light if everything were drawn now.
    fn is_lit(&self, view: usize) -> bool {
        (self.press.clone()).draw(place(self.views[view].row), view)
    }
}

impl Model for Screen {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let view = |row| View {
            row,
            drawn: row,
            due: false,
            shows_light: false,
        };
        State {
            press: Press::idle(),
            views: [view(0), view(1), view(2)],
            finger: false,
            timers: Vec::new(),
            lingers: false,
            touches: 0,
            moves: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for (ix, (turn, lit)) in s.timers.iter().enumerate() {
            // The one that lights is the shortest.
            if *lit || !s.timers.contains(&(*turn, true)) {
                actions.push(Action::Timer(ix));
            }
        }
        if s.views.iter().any(|view| view.due) {
            actions.push(Action::Frame);
        }
        if s.finger {
            actions.extend([Action::Lift, Action::End, Action::Scroll]);
        } else if s.touches < TOUCHES {
            actions.extend([None, Some(NEAR), Some(MOVING)].map(Action::Touch));
        }
        if s.moves < MOVES {
            actions.push(Action::Move);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Timer(_) | Action::Frame)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Touch(on) => {
                s.touches += 1;
                s.finger = true;
                s.lingers = s.views.iter().any(|view| view.shows_light);
                let turn = s.press.start();
                for (ix, view) in s.views.iter().enumerate() {
                    s.press.is_there(place(view.drawn), ix);
                }
                if let Some(on) = on {
                    s.press.touched(place(s.views[on].drawn));
                }
                s.timers.extend([(turn, true), (turn, false)]);
            }
            Action::Lift => {
                s.finger = false;
                let turn = s.press.turn();
                s.light(turn, false);
                s.light(turn, true);
                s.timers.push((turn, false));
            }
            Action::End => {
                s.finger = false;
                s.light(s.press.turn(), false);
            }
            Action::Scroll => {
                s.finger = false;
                s.lingers = false;
                let views = s.press.cancel();
                s.redraw(views);
            }
            Action::Move => {
                s.moves += 1;
                let view = &mut s.views[MOVING];
                view.row = 1 - view.row;
                view.due = true;
            }
            Action::Timer(ix) => {
                let (turn, lit) = s.timers.remove(ix);
                s.light(turn, lit);
            }
            Action::Frame => {
                for (ix, view) in s.views.iter_mut().enumerate() {
                    if std::mem::take(&mut view.due) {
                        view.drawn = view.row;
                        view.shows_light = s.press.draw(place(view.row), ix);
                    }
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a view that is not redrawn looks as if it were",
                "□ (¬lingers ∧ ¬due(v) ⇒ (shows(v) ⇔ lit(v)))",
                |_, s: &State| {
                    let up_to_date =
                        |(ix, view): (usize, &View)| view.due || view.shows_light == s.is_lit(ix);
                    s.lingers || s.views.iter().enumerate().all(up_to_date)
                },
            ),
            Rule::always(
                "a view without the finger on it is left alone",
                "□ ¬due(elsewhere)",
                |_, s: &State| !s.views[ELSEWHERE].due,
            ),
            Rule::step(
                "what an earlier touch left behind does not end a later light",
                "□ (timer(t) ∧ t < turn ⇒ lit′ = lit)",
                |_, before: &State, action, after: &State| match action {
                    Action::Timer(ix) if before.timers[*ix].0 < before.press.turn => {
                        before.press.lit == after.press.lit
                    }
                    _ => true,
                },
            ),
            Rule::settled(
                "every light goes out",
                "◇□ ¬shows(v)",
                |_, s: &State| !s.views.iter().any(|view| view.shows_light),
            ),
            Rule::possible(
                "a tap shows after the finger is lifted",
                "∃◇ (¬finger ∧ shows(near))",
                |_, s: &State| !s.finger && s.views[NEAR].shows_light,
            ),
        ]
    }
}

#[test]
fn the_light_is_drawn_and_goes_out_without_redrawing_the_rest() {
    check(&Screen);
}
