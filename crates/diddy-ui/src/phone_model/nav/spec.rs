//! Going back while screens open and vanish, in every order in which taps, swipes, the end of
//! the slide and the server can come.

use diddy_spec::{Model, Rule, check};

use super::*;

const TAPS: u8 = 4;

struct Phone;

#[derive(Clone, Debug)]
struct State {
    nav: Nav,
    /// What the app has open: a room, and what lies over it.
    open: Vec<u8>,
    /// What the user wants to see.
    wanted: Vec<u8>,
    /// Slides whose end has not come yet.
    slides: Vec<Leaving>,
    taps: u8,
    returned: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// A room, from the lists.
    Open(u8),
    /// The members of the room, over it.
    OpenOver,
    Back,
    Swipe,
    LetGo,
    /// The room was left on another device.
    Vanish,
    SlideOver(usize),
}

const MEMBERS: u8 = 9;

/// The slides take no time here: only the order of events counts.
fn now() -> Instant {
    static NOW: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *NOW.get_or_init(Instant::now)
}

fn sync(s: &mut State) {
    s.nav.sync(s.open.iter().map(u8::to_string).collect());
}

impl Model for Phone {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            nav: Nav::default(),
            open: Vec::new(),
            wanted: Vec::new(),
            slides: Vec::new(),
            taps: 0,
            returned: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.slides.len()).map(Action::SlideOver).collect();
        if s.taps < TAPS {
            let leaving = s.nav.leaving.is_some();
            // While a room slides out the list under it can be tapped, on the same room too.
            if s.open.is_empty() || (leaving && s.open.len() == 1) {
                actions.extend([1, 2].map(Action::Open));
            }
            // And the room while its members do.
            if s.open.len() == 1 && !leaving || (leaving && s.open.len() == 2) {
                actions.push(Action::OpenOver);
            }
            if !s.open.is_empty() {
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
                s.nav.reopen();
                s.open = vec![room];
                s.wanted = s.open.clone();
            }
            Action::OpenOver => {
                s.nav.reopen();
                s.open.truncate(1);
                s.open.push(MEMBERS);
                s.wanted = s.open.clone();
            }
            Action::Back => {
                // While something slides out, going back again does nothing.
                if let Some(leaving) = s.nav.leave(now()) {
                    s.slides.push(leaving);
                    s.wanted = s.open[..s.open.len() - 1].to_vec();
                }
            }
            Action::Swipe => s.nav.swipe(0.5, now()),
            Action::LetGo => s.nav.stay(now()),
            Action::Vanish => {
                s.open.clear();
                s.wanted.clear();
            }
            Action::SlideOver(at) => {
                let leaving = s.slides.remove(at);
                if s.nav.is_over(leaving) {
                    s.open.pop();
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
                "what is open covers what is under it, unless a finger holds it",
                "◇□ (finger = ∅ ⇒ openness = 1)",
                |_, s: &State| s.nav.finger.is_some() || s.nav.rests_at() == 1.,
            ),
            Rule::always(
                "no finger holds what is not there",
                "□ (open = ∅ ⇒ finger = ∅)",
                |_, s: &State| !s.open.is_empty() || s.nav.finger.is_none(),
            ),
            Rule::possible(
                "going back returns to what was before",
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
