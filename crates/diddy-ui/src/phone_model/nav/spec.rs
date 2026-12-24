//! Going back while rooms open and vanish, in every order in which taps, swipes, the end of the
//! slide and the server can come.

use diddy_spec::{Model, Rule, check};

use super::*;

const TAPS: u8 = 4;

struct Phone;

#[derive(Clone, Debug)]
struct State {
    nav: Nav,
    /// What the app has open.
    open: Option<u8>,
    /// What the user wants to see: a room, or the lists.
    wanted: Option<u8>,
    /// Slides whose end has not come yet.
    slides: Vec<Leaving>,
    taps: u8,
    returned: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open(u8),
    Back,
    Swipe,
    LetGo,
    /// The room was left on another device.
    Vanish,
    SlideOver(usize),
}

/// The slides take no time here: only the order of events counts.
fn now() -> Instant {
    static NOW: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *NOW.get_or_init(Instant::now)
}

fn sync(s: &mut State) {
    s.nav.sync(s.open.map(|room| room.to_string()), now());
}

impl Model for Phone {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            nav: Nav::default(),
            open: None,
            wanted: None,
            slides: Vec::new(),
            taps: 0,
            returned: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.slides.len()).map(Action::SlideOver).collect();
        if s.taps < TAPS {
            // While a room slides out the list under it can be tapped, on the same room too.
            if s.open.is_none() || s.nav.leaving.is_some() {
                actions.extend([1, 2].map(Action::Open));
            }
            if s.open.is_some() {
                actions.extend([Action::Back, Action::Swipe, Action::Vanish]);
            }
            if s.nav.finger.is_some() {
                actions.push(Action::LetGo);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::SlideOver(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        if !matches!(action, Action::SlideOver(_)) {
            s.taps += 1;
        }
        match *action {
            Action::Open(room) => {
                s.nav.reopen(now());
                s.open = Some(room);
                s.wanted = Some(room);
            }
            Action::Back => {
                s.slides.extend(s.nav.leave(now()));
                s.wanted = None;
            }
            Action::Swipe => s.nav.swipe(0.5),
            Action::LetGo => s.nav.stay(now()),
            Action::Vanish => {
                s.open = None;
                s.wanted = None;
            }
            Action::SlideOver(at) => {
                let leaving = s.slides.remove(at);
                if s.nav.is_over(leaving) {
                    s.open = None;
                    s.returned = true;
                }
            }
        }
        sync(s);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "what the user went to last is open",
                "◇□ (open = wanted)",
                |_, s: &State| s.open == s.wanted,
            ),
            Rule::settled(
                "what is open covers the lists, unless a finger holds it",
                "◇□ (finger = ∅ ⇒ openness = [open ≠ ∅])",
                |_, s: &State| {
                    let end = now() + SLIDE;
                    s.nav.finger.is_some()
                        || s.nav.openness(end) == f32::from(u8::from(s.open.is_some()))
                },
            ),
            Rule::always(
                "no finger holds what is not there",
                "□ (open = ∅ ⇒ finger = ∅)",
                |_, s: &State| s.open.is_some() || s.nav.finger.is_none(),
            ),
            Rule::possible(
                "going back returns to the lists",
                "∃◇ returned",
                |_, s: &State| s.returned,
            ),
        ]
    }
}

#[test]
fn going_back_closes_only_what_was_left() {
    check(&Phone);
}
