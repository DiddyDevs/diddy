//! What a film shows in every order in which views can draw it, time can pass
//! and decoded frames can arrive.

use diddy_spec::{Model, Rule, check};

use super::*;

/// Longer than two frames, so that a stop is possible.
const END_MS: u64 = 60;
const STEP_MS: u64 = 10;
/// A frame's delay; more than [`SHORTEST_DELAY_MS`].
const DELAY_MS: u32 = 20;

struct Playing;

#[derive(Clone, Debug)]
struct State {
    now: u64,
    film: Film<u32>,
    /// Frames being decoded, and how many were asked for in all.
    decoding: u32,
    decoded: u32,
    /// When a view draws by itself next.
    wake: Option<u64>,
    /// A view waits for a late frame.
    late: bool,
    /// How long the frame that was replaced last had been shown.
    shown_for: Option<u64>,
    shown_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Draw,
    Wake,
    Arrive,
    Tick,
}

impl State {
    fn draw(&mut self) {
        let turn = self.film.play(self.now);
        if turn.over.is_some() {
            self.shown_for = Some(self.now - self.shown_at);
            self.shown_at = self.now;
        }
        if turn.ask {
            self.decoding += 1;
        }
        self.wake = turn.wake_ms.map(|wait| self.now + wait);
        self.late = turn.wake_ms.is_none();
    }

    fn due(&self) -> bool {
        self.wake.is_some_and(|at| at <= self.now)
    }
}

impl Model for Playing {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            now: 0,
            film: Film::new(0, DELAY_MS, 0),
            decoding: 0,
            decoded: 0,
            wake: None,
            late: false,
            shown_for: None,
            shown_at: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.now < END_MS {
            actions.push(Action::Draw);
            actions.push(Action::Tick);
        }
        if s.due() {
            actions.push(Action::Wake);
        }
        if s.decoding > 0 {
            actions.push(Action::Arrive);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        *action != Action::Draw
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Draw => s.draw(),
            Action::Wake => {
                s.wake = None;
                // The clock of the search ends; the film would not.
                if s.now < END_MS {
                    s.draw();
                }
            }
            Action::Arrive => {
                s.decoding -= 1;
                s.decoded += 1;
                let waited = s.film.arrived(s.decoded, DELAY_MS, s.now);
                if waited && s.late && s.now < END_MS {
                    s.draw();
                }
            }
            Action::Tick => s.now += STEP_MS,
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "one frame is decoded at a time and at most one waits",
                "□ (|decoding| + |next| ≤ 1)",
                |_, s: &State| s.decoding + u32::from(s.film.next.is_some()) <= 1,
            ),
            Rule::step(
                "no frame is skipped",
                "□ (a ⇒ shown′ ∈ {shown, shown + 1})",
                |_, s: &State, _, t: &State| {
                    let (from, to) = (*s.film.shown(), *t.film.shown());
                    to == from || to == from + 1
                },
            ),
            Rule::always(
                "no frame is hurried through",
                "□ (shown_for ≥ delay / 2)",
                |_, s: &State| {
                    s.shown_for
                        .is_none_or(|shown| shown >= u64::from(DELAY_MS) / 2)
                },
            ),
            Rule::always(
                "a film that was drawn goes on",
                "□ (drawn ⇒ wake ∨ late ∧ (decoding ∨ next))",
                |_, s: &State| {
                    let drawn = s.decoding + s.decoded > 0 && s.now < END_MS;
                    !drawn || s.wake.is_some() || (s.late && s.decoding > 0)
                },
            ),
            Rule::possible("it plays", "∃◇ (shown ≥ 2)", |_, s: &State| {
                *s.film.shown() >= 2
            }),
        ]
    }
}

#[test]
fn a_film_plays_every_frame_in_every_order() {
    check(&Playing);
}
