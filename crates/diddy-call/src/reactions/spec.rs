//! What a tile shows while reactions come in and their timer fires, in every order. The timer may
//! be late: a reaction can come after the last one's time is up and before the timer took it down.

use std::collections::BTreeMap;

use diddy_spec::{Model, Rule, check};

use super::*;

const EMOJI: [&str; 2] = ["👏", "🎉"];
const MEMBERS: [&str; 2] = ["bob", "eve"];

struct Tiles {
    start: Instant,
    reactions: u8,
    seconds: u8,
}

#[derive(Clone, Debug, Default)]
struct State {
    showing: Reactions,
    sent: u8,
    second: u8,
    /// What each member's tile has to show, and the second it goes away.
    owed: BTreeMap<&'static str, (&'static str, u8)>,
    /// Somebody's reaction came after their last one was over.
    again: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    React(&'static str, &'static str),
    SecondPasses,
    TimerFires,
}

impl Tiles {
    fn now(&self, s: &State) -> Instant {
        self.start + Duration::from_secs(s.second.into())
    }

    fn timer_is_due(&self, s: &State) -> bool {
        s.showing.next_change().is_some_and(|at| at <= self.now(s))
    }
}

fn is_showing(s: &State, member: &str) -> bool {
    s.owed.get(member).is_some_and(|(_, end)| s.second < *end)
}

impl Model for Tiles {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        // None so late that the clock stops before its time is up.
        if s.sent < self.reactions && s.second + SHOWN_FOR.as_secs() as u8 <= self.seconds {
            for member in MEMBERS {
                actions.extend(EMOJI.map(|emoji| Action::React(member, emoji)));
            }
        }
        if s.second < self.seconds {
            actions.push(Action::SecondPasses);
        }
        if self.timer_is_due(s) {
            actions.push(Action::TimerFires);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::SecondPasses | Action::TimerFires)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::React(member, emoji) => {
                s.sent += 1;
                if !is_showing(s, member) {
                    let end = s.second + SHOWN_FOR.as_secs() as u8;
                    s.again |= s.owed.insert(member, (emoji, end)).is_some();
                }
                let now = self.now(s);
                s.showing.receive(member, emoji, now);
            }
            Action::SecondPasses => s.second += 1,
            Action::TimerFires => {
                let now = self.now(s);
                s.showing.expire(now);
            }
        }
    }

    /// `shows` is the emoji on a member's tile, `first` the one they sent while nothing of theirs
    /// was showing.
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a tile shows the first reaction for its whole time",
                "□ (t < end ⇒ shows = first)",
                |_, s: &State| {
                    MEMBERS.iter().all(|member| {
                        !is_showing(s, member)
                            || s.showing.of(member) == s.owed.get(member).map(|owed| owed.0)
                    })
                },
            ),
            Rule::step(
                "the timer takes down what is over",
                "□ (timer ⇒ ∀ m: shows′ ⇒ t < end)",
                |_, _, action: &Action, after: &State| {
                    *action != Action::TimerFires
                        || MEMBERS.iter().all(|member| {
                            after.showing.of(member).is_none() || is_showing(after, member)
                        })
                },
            ),
            Rule::settled(
                "in the end no reaction is left",
                "◇□ (∀ m: ¬shows)",
                |_, s: &State| MEMBERS.iter().all(|member| s.showing.of(member).is_none()),
            ),
            Rule::possible(
                "a member reacts again after the first is gone",
                "∃◇ again",
                |_, s: &State| s.again,
            ),
        ]
    }
}

#[test]
fn what_the_tiles_show() {
    check(&Tiles {
        start: Instant::now(),
        reactions: 3,
        seconds: 12,
    });
}
