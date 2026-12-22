//! Which messages an open room shows while they age, in every order in which
//! messages can arrive, the room's limit can change, time can pass and the
//! timer can fire.

use diddy_spec::{Model, Rule, check};

use super::tests::message;
use super::*;

const END_MS: u64 = 7;

struct Ageing {
    rules: fn() -> Vec<Rule<Ageing>>,
}

#[derive(Clone, Debug)]
struct State {
    now: u64,
    hide_after: Option<u64>,
    items: Vec<TimelineItem>,
    filter: TimelineFilter,
    /// Whether each row is drawn, as it was measured last.
    drawn: Vec<bool>,
    /// When the timer fires.
    timer: Option<u64>,
    arrivals: u8,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// A message this old comes in: a new one, or one from history.
    Arrive {
        age: u64,
    },
    Limit(Option<u64>),
    Tick,
    Timer,
}

impl State {
    /// What the views do after every change.
    fn look(&mut self) {
        let seen = look(&self.items, &mut self.filter, self.hide_after, self.now);
        for ix in seen.changed {
            self.drawn[ix] = is_shown(&self.items, ix, &self.filter);
        }
        self.timer = seen
            .next
            .map(|wait| self.now + u64::try_from(wait.as_millis()).unwrap_or(u64::MAX));
    }

    fn due(&self) -> bool {
        self.timer.is_some_and(|at| at <= self.now)
    }

    fn expired(&self, ix: usize) -> bool {
        let ItemKind::Event(event) = &self.items[ix].kind else {
            return false;
        };
        self.hide_after
            .is_some_and(|age| event.timestamp_ms + age < self.now)
    }
}

impl Model for Ageing {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            // Late enough for history to be sent before now.
            now: 3,
            hide_after: None,
            items: Vec::new(),
            filter: TimelineFilter::SHOW_ALL,
            drawn: Vec::new(),
            timer: None,
            arrivals: 0,
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.arrivals < 2 {
            actions.extend([0, 3].map(|age| Action::Arrive { age }));
        }
        if s.changes < 2 {
            actions.extend(
                [None, Some(1), Some(4)]
                    .into_iter()
                    .filter(|limit| *limit != s.hide_after)
                    .map(Action::Limit),
            );
        }
        if s.due() {
            actions.push(Action::Timer);
        } else if s.now < END_MS {
            actions.push(Action::Tick);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Tick | Action::Timer)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Arrive { age } => {
                s.arrivals += 1;
                let item = message(&s.arrivals.to_string(), s.now - age);
                s.items.push(item);
                // A new row is measured when it is first drawn.
                s.drawn.push(true);
                s.look();
                let ix = s.items.len() - 1;
                s.drawn[ix] = is_shown(&s.items, ix, &s.filter);
            }
            Action::Limit(limit) => {
                s.changes += 1;
                s.hide_after = limit;
                s.look();
            }
            Action::Tick => s.now += 1,
            Action::Timer => s.look(),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        (self.rules)()
    }
}

fn nothing_young_is_hidden() -> Rule<Ageing> {
    Rule::always(
        "a message that has not expired is drawn",
        "□ (¬expired(m) ⇒ drawn(m))",
        |_, s: &State| (0..s.items.len()).all(|ix| s.expired(ix) || s.drawn[ix]),
    )
}

fn rows_follow_the_filter() -> Rule<Ageing> {
    Rule::always(
        "every row is measured as the filter has it",
        "□ (drawn(m) ⇔ shown(filter, m))",
        |_, s: &State| {
            (0..s.items.len()).all(|ix| s.drawn[ix] == is_shown(&s.items, ix, &s.filter))
        },
    )
}

fn expired_messages_go() -> Rule<Ageing> {
    Rule::settled(
        "in the end exactly the expired messages are gone",
        "◇□ (drawn(m) ⇔ ¬expired(m))",
        |_, s: &State| (0..s.items.len()).all(|ix| s.drawn[ix] != s.expired(ix)),
    )
}

fn a_message_comes_back() -> Rule<Ageing> {
    Rule::possible(
        "a longer limit can bring a hidden message back",
        "∃◇ (hidden(m) ∧ limit = off)",
        |_, s: &State| s.changes == 2 && s.hide_after.is_none() && s.drawn.len() == 2,
    )
}

#[test]
fn messages_age_out() {
    check(&Ageing {
        rules: || {
            vec![
                nothing_young_is_hidden(),
                rows_follow_the_filter(),
                expired_messages_go(),
                a_message_comes_back(),
            ]
        },
    });
}
