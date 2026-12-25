//! The pictures of one view, in every order in which the server fails and
//! answers, time passes and one scrolls.

use std::collections::BTreeMap;
use std::fmt;

use diddy_spec::{Model, Rule, check};

use super::*;

const PICTURES: u8 = 3;
const AT_ONCE: usize = 2;
/// Answers a server that is down gives before it is up again.
const MOST_FAILURES: u8 = 5;

struct Pictures;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picture {
    None,
    Loading,
    Ready,
}

#[derive(Clone)]
struct State {
    now: u64,
    retries: Retries<u8>,
    pictures: [Picture; PICTURES as usize],
    /// Asked for again, and not by the connection that was lost.
    again: [bool; PICTURES as usize],
    /// When each failed last, unless the connection came back since.
    failed: [Option<u64>; PICTURES as usize],
    server_up: bool,
    failures: u8,
    shown: bool,
    scrolls: u8,
}

/// Without what does not matter: the order of the map, and which time it is.
impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let missing: BTreeMap<_, _> = self
            .retries
            .missing
            .iter()
            .map(|(key, missing)| {
                let due = missing.due_ms.saturating_sub(self.now);
                (key, (missing.failures, due, missing.wanted, missing.trying))
            })
            .collect();
        f.debug_struct("State")
            .field("pictures", &self.pictures)
            .field("again", &self.again)
            .field("missing", &missing)
            .field("server_up", &self.server_up)
            .field("failures", &self.failures)
            .field("shown", &self.shown)
            .field("scrolls", &self.scrolls)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// The request for a picture ends.
    End(u8),
    /// The timer of the glue fires.
    Wake,
    BackOnline,
    /// The pictures are scrolled off the screen, or back.
    Scroll,
}

impl State {
    fn draw(&mut self) {
        if !self.shown {
            return;
        }
        for picture in 0..PICTURES {
            let ix = usize::from(picture);
            if self.pictures[ix] == Picture::None && self.retries.may_load(&picture, self.now) {
                self.pictures[ix] = Picture::Loading;
                self.again[ix] = self.retries.is_missing(&picture);
            }
        }
    }
}

impl Model for Pictures {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            now: 0,
            retries: Retries {
                at_once: AT_ONCE,
                ..Retries::default()
            },
            pictures: [Picture::None; PICTURES as usize],
            again: [false; PICTURES as usize],
            failed: [None; PICTURES as usize],
            server_up: false,
            failures: 0,
            shown: true,
            scrolls: 0,
        };
        state.draw();
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        let more = s.server_up || s.failures < MOST_FAILURES;
        if more {
            let loading = |picture: &u8| s.pictures[usize::from(*picture)] == Picture::Loading;
            actions.extend((0..PICTURES).filter(loading).map(Action::End));
            if s.retries.next_ms(s.now).is_some() {
                actions.push(Action::Wake);
            }
        }
        if !s.server_up {
            actions.push(Action::BackOnline);
        }
        if s.scrolls < 2 {
            actions.push(Action::Scroll);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        *action != Action::Scroll
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::End(picture) => {
                let ix = usize::from(picture);
                s.again[ix] = false;
                if s.server_up {
                    s.pictures[ix] = Picture::Ready;
                    s.retries.arrived(&picture);
                } else {
                    s.pictures[ix] = Picture::None;
                    s.failed[ix] = Some(s.now);
                    s.failures += 1;
                    s.retries.not_loaded(picture, s.now);
                }
                s.draw();
            }
            Action::Wake => {
                s.now += s.retries.next_ms(s.now).unwrap_or_default();
                if !s.retries.take_due(s.now).is_empty() {
                    s.draw();
                }
            }
            Action::BackOnline => {
                s.server_up = true;
                s.failed = [None; PICTURES as usize];
                s.again = [false; PICTURES as usize];
                s.retries.start_over(s.now);
            }
            Action::Scroll => {
                s.scrolls += 1;
                s.shown = !s.shown;
                s.draw();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "what is shown gets there once the server answers",
                "◇□ (shown ⇒ ∀p: ready(p))",
                |_, s: &State| !s.shown || s.pictures.iter().all(|p| *p == Picture::Ready),
            ),
            Rule::always(
                "only a few are asked for again at the same time",
                "□ (|{p: again(p)}| ≤ 2)",
                |_, s: &State| s.again.iter().filter(|again| **again).count() <= AT_ONCE,
            ),
            Rule::step(
                "a server that is down is left alone for a while",
                "□ (loading′(p) ∧ ¬loading(p) ⇒ now′ ≥ failed(p) + 10 s)",
                |_, before: &State, _, after: &State| {
                    (0..PICTURES as usize).all(|p| {
                        let asked = before.pictures[p] != Picture::Loading
                            && after.pictures[p] == Picture::Loading;
                        !asked || after.failed[p].is_none_or(|at| after.now >= at + FIRST_WAIT_MS)
                    })
                },
            ),
            Rule::possible(
                "all of them fail",
                "∃◇ (∀p: missing(p))",
                |_, s: &State| (0..PICTURES).all(|p| s.retries.is_missing(&p)),
            ),
        ]
    }
}

#[test]
fn pictures_that_did_not_come_are_asked_for_again() {
    check(&Pictures);
}
