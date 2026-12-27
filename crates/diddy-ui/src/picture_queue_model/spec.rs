//! What is downloaded in every order in which one can scroll through a room and
//! its pictures can come, slowly or not at all.

use diddy_spec::{Model, Rule, check};

use super::*;

/// One in each row. One row is on screen, and the one below is read ahead.
const PICTURES: usize = 4;
/// The server never sends these.
const DEAD: [usize; 2] = [0, 1];

struct Room;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picture {
    Unasked,
    Waiting,
    /// It is its turn, but the task that downloads it has not run yet.
    Called,
    Coming,
    /// It has taken so long that it gave its place back.
    Slow,
    Loaded,
}

#[derive(Clone, Debug)]
struct State {
    queue: Queue<usize>,
    row: usize,
    pictures: [Picture; PICTURES],
    /// Those that are waited for, in the order in which they were asked for.
    asked: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Scroll(usize),
    Begin(usize),
    TakeLong(usize),
    Arrive(usize),
}

impl State {
    fn wanted(&self, picture: usize) -> Wanted {
        wanted_from(self.row, picture)
    }

    /// The places that are taken.
    fn taken(&self) -> usize {
        let taken = |picture: &&Picture| matches!(picture, Picture::Called | Picture::Coming);
        self.pictures.iter().filter(taken).count()
    }

    fn call(&mut self) {
        let row = self.row;
        while let Some(picture) = self.queue.next(|picture| wanted_from(row, *picture)) {
            self.pictures[picture] = Picture::Called;
        }
    }

    fn give_back(&mut self) {
        self.queue.give_back();
        self.call();
    }

    fn scroll(&mut self, row: usize) {
        self.row = row;
        for picture in row..PICTURES.min(row + 2) {
            if self.pictures[picture] == Picture::Unasked {
                self.pictures[picture] = Picture::Waiting;
                self.asked.push(picture);
                self.queue.ask(picture);
            }
        }
        self.call();
    }

    /// `picture` is not waited for any more.
    fn done(&mut self, picture: usize, now: Picture) {
        self.pictures[picture] = now;
        self.asked.retain(|asked| *asked != picture);
    }

    /// Whether `picture` goes before `other`.
    fn before(&self, picture: usize, other: usize) -> bool {
        let rank = |picture: usize| {
            let asked = self.asked.iter().position(|asked| *asked == picture);
            (self.wanted(picture), asked)
        };
        rank(picture) > rank(other)
    }

    /// Those whose turn has come since `before`.
    fn called_since(&self, before: &Self) -> Vec<usize> {
        let called = |state: &Self, picture: usize| state.pictures[picture] == Picture::Called;
        (0..PICTURES)
            .filter(|picture| called(self, *picture) && !called(before, *picture))
            .collect()
    }
}

fn wanted_from(row: usize, picture: usize) -> Wanted {
    if picture == row {
        Wanted::Now
    } else if picture == row + 1 {
        Wanted::Soon
    } else {
        Wanted::Not
    }
}

impl Model for Room {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            queue: Queue {
                at_once: 2,
                ahead: 1,
                ..Queue::default()
            },
            row: 0,
            pictures: [Picture::Unasked; PICTURES],
            asked: Vec::new(),
        };
        state.scroll(0);
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for picture in 0..PICTURES {
            if picture != s.row {
                actions.push(Action::Scroll(picture));
            }
            let state = s.pictures[picture];
            if state == Picture::Called {
                actions.push(Action::Begin(picture));
            }
            if state == Picture::Coming {
                actions.push(Action::TakeLong(picture));
            }
            if matches!(state, Picture::Coming | Picture::Slow) && !DEAD.contains(&picture) {
                actions.push(Action::Arrive(picture));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Scroll(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Scroll(row) => s.scroll(row),
            Action::Begin(picture) => {
                if s.wanted(picture) == Wanted::Not {
                    s.done(picture, Picture::Unasked);
                    s.give_back();
                } else {
                    s.pictures[picture] = Picture::Coming;
                }
            }
            Action::TakeLong(picture) => {
                s.pictures[picture] = Picture::Slow;
                s.give_back();
            }
            Action::Arrive(picture) => {
                let slow = s.pictures[picture] == Picture::Slow;
                s.done(picture, Picture::Loaded);
                if !slow {
                    s.give_back();
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only a few are waited for at once",
                "□ |called ∪ coming| ≤ AT_ONCE",
                |_, s: &State| s.taken() <= s.queue.at_once,
            ),
            Rule::step(
                "what is on screen goes first, and the newest of it",
                "□ (called′(p) ∧ ¬called(p) ∧ waiting′(q) ⇒ (wanted′(p), asked(p)) > (wanted′(q), asked(q)))",
                |_, s: &State, _, t: &State| {
                    let waiting = |picture: &usize| t.pictures[*picture] == Picture::Waiting;
                    let waiting: Vec<_> = (0..PICTURES).filter(waiting).collect();
                    let called = t.called_since(s);
                    called
                        .iter()
                        .all(|picture| waiting.iter().all(|other| t.before(*picture, *other)))
                },
            ),
            Rule::step(
                "reading ahead leaves a place for what comes on screen",
                "□ (called′(p) ∧ ¬called(p) ∧ wanted′(p) ≠ Now ⇒ |called′ ∪ coming′| ≤ AHEAD)",
                |_, s: &State, _, t: &State| {
                    let called = t.called_since(s);
                    let ahead = called.iter().any(|p| t.wanted(*p) != Wanted::Now);
                    !ahead || t.taken() <= t.queue.ahead
                },
            ),
            Rule::settled(
                "what is on screen comes, whatever hangs",
                "◇□ (row = p ⇒ loaded(p) ∨ p ∈ DEAD ∧ slow(p))",
                |_, s: &State| match s.pictures[s.row] {
                    Picture::Loaded => true,
                    Picture::Slow => DEAD.contains(&s.row),
                    _ => false,
                },
            ),
            Rule::possible(
                "a picture can fly by before it is downloaded",
                "∃◇ (waiting(p) ∧ wanted(p) = Not)",
                |_, s: &State| {
                    (0..PICTURES).any(|picture| {
                        s.pictures[picture] == Picture::Waiting && s.wanted(picture) == Wanted::Not
                    })
                },
            ),
        ]
    }
}

#[test]
fn what_one_looks_at_is_downloaded_first() {
    check(&Room);
}
