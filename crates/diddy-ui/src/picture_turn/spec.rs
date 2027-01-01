//! Who downloads next, in every order in which pictures are scrolled on and off the screen and
//! their downloads end.

use diddy_spec::{Model, Rule, check};

use super::*;

const PICTURES: usize = 4;
const PLACES: usize = 2;

/// The pictures of one timeline.
struct Pictures;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picture {
    /// Nobody asked for it, or it was scrolled past while it waited.
    None,
    Queued,
    /// Its turn has come, its task has not run yet.
    Called,
    Loading,
    Loaded,
}

#[derive(Clone, Debug)]
struct State {
    turns: Turns<usize>,
    pictures: [Picture; PICTURES],
    on_screen: [bool; PICTURES],
    /// The queued ones in the order they asked, kept without the code under test.
    line: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// A picture is scrolled into view, or out of it.
    Scroll(usize),
    /// The task of one whose turn has come runs.
    Run(usize),
    /// A download ends.
    Arrive(usize),
}

impl State {
    fn at_work(&self) -> usize {
        let at_work = |picture: &&Picture| matches!(picture, Picture::Called | Picture::Loading);
        self.pictures.iter().filter(at_work).count()
    }

    /// As dropping a `Turn` does.
    fn leave(&mut self) {
        pass_on(&mut self.turns, |next| {
            self.pictures[next] = Picture::Called;
            self.line.retain(|picture| *picture != next);
            true
        });
    }
}

impl Model for Pictures {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            turns: Turns::new(PLACES),
            pictures: [Picture::None; PICTURES],
            on_screen: [false; PICTURES],
            line: Vec::new(),
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..PICTURES).map(Action::Scroll).collect();
        for (picture, state) in s.pictures.iter().enumerate() {
            match state {
                Picture::Called => actions.push(Action::Run(picture)),
                Picture::Loading => actions.push(Action::Arrive(picture)),
                Picture::None | Picture::Queued | Picture::Loaded => {}
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Scroll(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Scroll(picture) => {
                s.on_screen[picture] = !s.on_screen[picture];
                // Drawing it asks for it, as `media_cache::still` does.
                if s.on_screen[picture] && s.pictures[picture] == Picture::None {
                    if s.turns.come(picture).is_some() {
                        s.pictures[picture] = Picture::Called;
                    } else {
                        s.pictures[picture] = Picture::Queued;
                        s.line.push(picture);
                    }
                }
            }
            Action::Run(picture) => {
                if still_wanted(!s.on_screen[picture]) {
                    s.pictures[picture] = Picture::Loading;
                } else {
                    s.pictures[picture] = Picture::None;
                    s.leave();
                }
            }
            Action::Arrive(picture) => {
                s.pictures[picture] = Picture::Loaded;
                s.leave();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "never more are at work than there are places",
                "□ (|called ∪ loading| ≤ places)",
                |_, s: &State| s.at_work() <= PLACES,
            ),
            Rule::always(
                "no place is free while a picture waits",
                "□ (queued ≠ ∅ ⇒ |called ∪ loading| = places)",
                |_, s: &State| !s.pictures.contains(&Picture::Queued) || s.at_work() == PLACES,
            ),
            Rule::settled(
                "what is on screen is loaded",
                "◇□ ∀p: on_screen(p) ⇒ loaded(p)",
                |_, s: &State| {
                    (0..PICTURES).all(|p| !s.on_screen[p] || s.pictures[p] == Picture::Loaded)
                },
            ),
            Rule::step(
                "one that is off screen when its turn comes is not downloaded",
                "□ (loading′(p) ∧ ¬loading(p) ⇒ on_screen(p))",
                |_, before: &State, _, after: &State| {
                    (0..PICTURES).all(|p| {
                        let asked = before.pictures[p] != Picture::Loading
                            && after.pictures[p] == Picture::Loading;
                        !asked || before.on_screen[p]
                    })
                },
            ),
            Rule::step(
                "who asked last is next",
                "□ (queued(p) ∧ called′(p) ⇒ p = last(line))",
                |_, before: &State, _, after: &State| {
                    (0..PICTURES).all(|p| {
                        let called = before.pictures[p] == Picture::Queued
                            && after.pictures[p] == Picture::Called;
                        !called || before.line.last() == Some(&p)
                    })
                },
            ),
            Rule::possible(
                "one is scrolled past while it waits",
                "∃◇ ∃p: queued(p) ∧ ¬on_screen(p)",
                |_, s: &State| {
                    (0..PICTURES).any(|p| s.pictures[p] == Picture::Queued && !s.on_screen[p])
                },
            ),
        ]
    }
}

#[test]
fn pictures_on_screen_are_downloaded_before_those_scrolled_past() {
    check(&Pictures);
}
