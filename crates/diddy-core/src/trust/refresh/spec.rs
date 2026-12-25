//! A mark says what the SDK thinks of the sender by now, in every order in which messages are
//! loaded and people are verified, sign their devices or change their identity.

use std::collections::VecDeque;

use diddy_spec::{Model, Rule, check};

use super::super::{TrustReason, TrustSeverity};
use super::*;

const OWN: &str = "@me:x";
const PEOPLE: [&str; 2] = ["@ada:x", "@bob:x"];

const fn red(reason: TrustReason) -> TrustWarning {
    TrustWarning {
        severity: TrustSeverity::Red,
        reason,
    }
}

const UNSIGNED: TrustWarning = red(TrustReason::UnsignedDevice);
const VIOLATION: TrustWarning = red(TrustReason::VerificationViolation);

/// Who sent a message and the warning it came with. The first two share a room key.
const MESSAGES: [(usize, TrustWarning); 4] =
    [(0, UNSIGNED), (0, UNSIGNED), (0, VIOLATION), (1, UNSIGNED)];

fn user(id: &str) -> OwnedUserId {
    UserId::parse(id).expect("a user ID")
}

fn key(message: usize) -> Key {
    let (person, came_with) = MESSAGES[message];
    Key {
        sender: user(PEOPLE[person]),
        session: "session".into(),
        came_with,
    }
}

struct Room {
    /// How often something changes about someone.
    changes: usize,
}

#[derive(Clone, Debug)]
struct State {
    /// What the SDK says about the room keys of each person.
    says: [Option<TrustWarning>; PEOPLE.len()],
    changes: usize,
    /// The changes the timeline has not heard of.
    news: VecDeque<Changed>,
    marks: Marks,
    /// The messages the timeline shows, each with its warning.
    shown: Vec<(usize, Option<TrustWarning>)>,
    /// What the last step asked about.
    asked: BTreeSet<Key>,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// A message comes in, or older ones are loaded.
    Load(usize),
    /// The person's identity or devices changed.
    Person(usize, Option<TrustWarning>),
    /// The own identity was verified: it vouches for everyone it signed.
    Own,
    /// The timeline hears of the first change.
    Hear,
}

impl State {
    /// What `NameCache` does with the keys that have to be asked about.
    fn ask(&mut self, keys: BTreeSet<Key>) {
        for key in &keys {
            let person = PEOPLE.iter().position(|id| key.sender == *id);
            let says = self.says[person.expect("one of them")];
            if self.marks.note(key, says) {
                for (message, warning) in &mut self.shown {
                    if self::key(*message) == *key {
                        *warning = self.marks.warning(key);
                    }
                }
            }
        }
        self.asked = keys;
    }

    fn change(&mut self, id: &str) {
        self.changes += 1;
        self.news.extend(Changed::by(&user(OWN), &[user(id)]));
    }
}

impl Model for Room {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            says: [Some(UNSIGNED); PEOPLE.len()],
            changes: 0,
            news: VecDeque::new(),
            marks: Marks::default(),
            shown: Vec::new(),
            asked: BTreeSet::new(),
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..MESSAGES.len())
            .filter(|message| !s.shown.iter().any(|(shown, _)| shown == message))
            .map(Action::Load)
            .collect();
        if s.changes < self.changes {
            for (person, now) in s.says.iter().enumerate() {
                actions.extend(
                    [None, Some(VIOLATION)]
                        .into_iter()
                        .filter(|says| says != now)
                        .map(|says| Action::Person(person, says)),
                );
            }
            actions.push(Action::Own);
        }
        if !s.news.is_empty() {
            actions.push(Action::Hear);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Hear)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.asked.clear();
        match *action {
            Action::Load(message) => {
                s.ask(s.marks.unknown([key(message)]));
                s.shown.push((message, s.marks.warning(&key(message))));
            }
            Action::Person(person, says) => {
                s.says[person] = says;
                s.change(PEOPLE[person]);
            }
            Action::Own => {
                s.says = [None; PEOPLE.len()];
                s.change(OWN);
            }
            Action::Hear => {
                let changed = s.news.pop_front().expect("there is news");
                s.ask(s.marks.concerned(&changed));
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "a message shows what the SDK says by now",
                "◇□ ∀ m ∈ shown: mark(m) = says(sender(m))",
                |_, s: &State| {
                    let mut shown = s.shown.iter();
                    shown.all(|(message, warning)| *warning == s.says[MESSAGES[*message].0])
                },
            ),
            Rule::step(
                "a change asks only about whom it concerns",
                "□ (hear(u) ∧ u ≠ me ⇒ ∀ k ∈ asked′: sender(k) = u)",
                |_, before: &State, action, after: &State| match (action, before.news.front()) {
                    (Action::Hear, Some(Changed::Users(users))) => {
                        after.asked.iter().all(|key| users.contains(&key.sender))
                    }
                    _ => true,
                },
            ),
            Rule::step(
                "loading a message asks only about a new key",
                "□ (load(m) ∧ (∃ n ∈ shown: key(n) = key(m)) ⇒ asked′ = ∅)",
                |_, before: &State, action, after: &State| {
                    let Action::Load(message) = *action else {
                        return true;
                    };
                    let mut shown = before.shown.iter();
                    after.asked.is_empty() || !shown.any(|(other, _)| key(*other) == key(message))
                },
            ),
            Rule::possible(
                "a mark goes away while the room is open",
                "∃◇ ∃ m ∈ shown: mark(m) = ∅",
                |_, s: &State| s.shown.iter().any(|(_, warning)| warning.is_none()),
            ),
        ]
    }

    fn show(&self, s: &State) -> String {
        format!("shown {:?}, the SDK says {:?}", s.shown, s.says)
    }
}

#[test]
fn marks_follow_what_changes_while_messages_load() {
    check(&Room { changes: 3 });
}
