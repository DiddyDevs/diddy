//! Contacts end up with the key of a profile that is for contacts, and nobody who was removed gets
//! a new one, in every order in which people come and go, devices are away and messages arrive.
//!
//! Alice has the profile. Bob and Eve are her contacts or not; each has one device.

use diddy_spec::{Model, Rule, check};

use super::*;

const ALICE: &str = "@alice:x";
const OTHERS: [&str; 2] = ["@bob:x", "@eve:x"];

struct Circles {
    /// How often a contact comes or goes, or loses the keys (a new sign-in).
    changes: usize,
}

#[derive(Clone, Debug, Default)]
struct Person {
    contact: bool,
    known: KnownKeys,
    /// To their device.
    inbox: Vec<Value>,
    /// Asked for the key of this ID and waits.
    asked: Option<String>,
}

#[derive(Clone, Debug)]
struct State {
    sharing: Value,
    /// The public field.
    field: Value,
    people: [Person; 2],
    /// Requests to Alice: who, and what.
    requests: Vec<(usize, Value)>,
    /// Alice's device has not yet looked at who is a contact now.
    behind: bool,
    keys: u8,
    changes: usize,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Change(usize),
    /// Signs in again: no keys, and what was on its way is gone.
    Lose(usize),
    Refresh,
    Deliver(usize),
    Look(usize),
    Answer,
}

impl State {
    fn current(&self) -> Option<ProfileKey> {
        Some(Circle::of(&self.sharing)?.key)
    }

    fn reads(&self, person: usize) -> bool {
        let keys = &self.people[person].known;
        sealed_with(&self.field)
            .and_then(|id| keys.get(ALICE, id))
            .is_some_and(|key| open(key, ALICE, &self.field).is_some())
    }

    fn send(&mut self, user: &str, key: &ProfileKey) {
        if let Some(person) = OTHERS.iter().position(|other| *other == user) {
            self.people[person].inbox.push(key_content(ALICE, key));
        }
    }

    fn refresh(&mut self) {
        self.behind = false;
        let people = OTHERS.iter().zip(&self.people);
        let contacts = Contacts {
            people: people
                .filter(|(_, person)| person.contact)
                .map(|(user, _)| (*user).to_owned())
                .collect(),
            unclear: BTreeSet::new(),
        };
        let new = ProfileKey::new([self.keys + 1; 32]);
        if let Some(next) = refresh(&self.sharing, &contacts, &new) {
            let tell = to_tell(&self.sharing, &next);
            self.sharing = next;
            let Some(key) = self.current() else { return };
            if key == new {
                self.keys += 1;
            }
            for user in tell {
                self.send(&user, &key);
            }
            self.field = seal(&key, ALICE, &json!({ "bio": "hi" })).unwrap();
        }
    }
}

impl Model for Circles {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            sharing: json!({ "audience": "contacts" }),
            field: Value::Null,
            people: Default::default(),
            requests: Vec::new(),
            behind: true,
            keys: 0,
            changes: 0,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.behind {
            actions.push(Action::Refresh);
        }
        if !state.requests.is_empty() {
            actions.push(Action::Answer);
        }
        for (person, now) in state.people.iter().enumerate() {
            if state.changes < self.changes {
                actions.push(Action::Change(person));
                actions.push(Action::Lose(person));
            }
            if !now.inbox.is_empty() {
                actions.push(Action::Deliver(person));
            }
            let id = sealed_with(&state.field).map(str::to_owned);
            if now.contact && !state.reads(person) && id.is_some() && now.asked != id {
                actions.push(Action::Look(person));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Change(_) | Action::Lose(_))
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Change(person) => {
                state.changes += 1;
                state.people[person].contact ^= true;
                state.behind = true;
            }
            Action::Lose(person) => {
                state.changes += 1;
                let contact = state.people[person].contact;
                state.people[person] = Person {
                    contact,
                    ..Person::default()
                };
            }
            Action::Refresh => state.refresh(),
            Action::Deliver(person) => {
                let message = state.people[person].inbox.remove(0);
                if let Some((user, key)) = received_key(&message, ALICE, OTHERS[person]) {
                    state.people[person].known.add(&user, key);
                }
            }
            Action::Look(person) => {
                let id = sealed_with(&state.field).unwrap().to_owned();
                state
                    .requests
                    .push((person, json!({ "user": ALICE, "id": id })));
                state.people[person].asked = Some(id);
            }
            Action::Answer => {
                let (person, content) = state.requests.remove(0);
                // As the service does: who is a contact is looked at first.
                state.refresh();
                let known = KnownKeys::default();
                let sharing = state.sharing.clone();
                if let Some((_, key)) = answer(&content, OTHERS[person], ALICE, &sharing, &known) {
                    state.send(OTHERS[person], &key);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "every contact can read the profile",
                "◇□ ∀ p: contact(p) ⇒ reads(p)",
                |_, s: &State| (0..2).all(|p| !s.people[p].contact || s.reads(p)),
            ),
            Rule::settled(
                "nobody else can read the profile",
                "◇□ ∀ p: reads(p) ⇒ contact(p)",
                |_, s: &State| (0..2).all(|p| s.people[p].contact || !s.reads(p)),
            ),
            Rule::step(
                "a key goes only to contacts",
                "□ (key → p ⇒ p ∈ circle′)",
                |_, before: &State, _, after: &State| {
                    let circle = Circle::of(&after.sharing);
                    (0..2).all(|p| {
                        after.people[p].inbox.len() <= before.people[p].inbox.len()
                            || (circle.as_ref()).is_some_and(|c| c.members.contains(OTHERS[p]))
                    })
                },
            ),
            Rule::possible(
                "a former contact still has an old key",
                "∃◇ ∃ p: ¬contact(p) ∧ known(p) ≠ ∅",
                |_, s: &State| {
                    let mut people = s.people.iter();
                    people.any(|person| !person.contact && person.known != KnownKeys::default())
                },
            ),
        ]
    }
}

#[test]
fn contacts_come_and_go() {
    check(&Circles { changes: 4 });
}
