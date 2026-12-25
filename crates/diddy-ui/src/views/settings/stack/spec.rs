//! Opening and leaving pages faster than they slide.

use diddy_spec::{Model, Rule, check};

use super::*;

const TAPS: u8 = 5;

struct Settings;

struct State {
    stack: Stack<u8, ()>,
    /// The pages the user wants to have under and before them.
    wanted: Vec<u8>,
    slides: Vec<Leaving>,
    taps: u8,
    returned: bool,
}

impl Clone for State {
    fn clone(&self) -> Self {
        Self {
            stack: Stack {
                open: self.stack.open.clone(),
                nav: self.stack.nav.clone(),
                leaving: self.stack.leaving,
            },
            wanted: self.wanted.clone(),
            slides: self.slides.clone(),
            ..*self
        }
    }
}

impl Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            stack,
            wanted,
            slides,
            taps,
            returned,
        } = self;
        write!(f, "open {:?}, leaving {:?}, ", stack.open, stack.leaving)?;
        write!(
            f,
            "wanted {wanted:?}, slides {slides:?}, taps {taps}, returned {returned}, "
        )?;
        write!(f, "{:?}", stack.nav)
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// A row of the page one sees, which leads to another page.
    Open(u8),
    Back,
    SlideOver(usize),
}

/// The slides take no time here: only the order of events counts.
fn now() -> Instant {
    static NOW: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *NOW.get_or_init(Instant::now)
}

fn open(stack: &Stack<u8, ()>) -> Vec<u8> {
    stack.open.iter().map(|(page, ())| *page).collect()
}

impl Model for Settings {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut stack = Stack::default();
        stack.start(0);
        State {
            stack,
            wanted: vec![0],
            slides: Vec::new(),
            taps: 0,
            returned: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.slides.len()).map(Action::SlideOver).collect();
        // With the first page gone there is nothing left to tap.
        if s.taps < TAPS && !s.stack.open.is_empty() {
            actions.push(Action::Back);
            if !s.wanted.is_empty() {
                actions.extend([1, 2].map(Action::Open));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::SlideOver(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Open(page) => {
                s.taps += 1;
                if s.wanted.last() != Some(&page) {
                    s.wanted.push(page);
                }
                s.stack.push(page);
            }
            Action::Back => {
                s.taps += 1;
                let before = s.stack.leaving;
                s.stack.back(now());
                // While a page slides out, going back again does nothing.
                if let Some(leaving) = s.stack.leaving
                    && s.stack.leaving != before
                {
                    s.slides.push(leaving);
                    s.wanted.pop();
                }
            }
            Action::SlideOver(at) => {
                let leaving = s.slides.remove(at);
                s.returned |= s.stack.slid_out(leaving).is_some();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the page the user went to last is on top, over the way there",
                "◇□ (open = wanted)",
                |_, s: &State| open(&s.stack) == s.wanted,
            ),
            Rule::always(
                "a page never lies directly on itself",
                "□ (open[i] ≠ open[i+1])",
                |_, s: &State| open(&s.stack).windows(2).all(|two| two[0] != two[1]),
            ),
            Rule::possible(
                "going back returns to the page before",
                "∃◇ returned",
                |_, s: &State| s.returned,
            ),
        ]
    }
}

#[test]
fn quick_taps_end_on_the_page_they_were_for() {
    check(&Settings);
}
