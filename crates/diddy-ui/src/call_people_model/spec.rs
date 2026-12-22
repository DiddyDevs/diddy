//! What plugins can ask about the people of a call, in every order in which people can join and
//! leave, the account can change, keys can arrive and answers can come back.
//!
//! Three people besides us, one device each: the keys of `a` are on this device from the start,
//! those of `b` only on the homeserver until they are looked up, those of `c` nowhere until they
//! arrive by themselves.

use std::collections::{BTreeMap, BTreeSet};

use diddy_spec::{Model, Rule, check};

use super::tests::{call, device};
use super::*;

const NAMES: [&str; 3] = ["a", "b", "c"];

fn user(name: &str) -> String {
    format!("@{name}:x")
}

fn member(name: &str) -> CallDevice {
    device(&user(name), name)
}

struct Lobby {
    rules: fn() -> Vec<Rule<Lobby>>,
}

#[derive(Clone, Debug)]
struct State {
    people: People,
    /// The account of the call we are in.
    account: Option<&'static str>,
    here: BTreeSet<&'static str>,
    /// Whose keys this account has on this device.
    keys: BTreeSet<&'static str>,
    checks: Vec<(Check, CallPeople)>,
    lookups: Vec<Lookup>,
    /// What plugins heard about last.
    told: CallPeople,
    /// How often each person's keys were looked up since they joined.
    lookup_count: BTreeMap<&'static str, u8>,
    moves: u8,
    switches: u8,
    arrivals: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Join(&'static str),
    Leave(&'static str),
    /// Another account takes the call over (or the call starts again).
    Switch,
    /// The keys of `c` come in with a sync.
    KeysArrive,
    Answer(usize),
    LookedUp(usize),
}

impl State {
    /// The glue: the plugin host hears of the call, plugins of its new list.
    fn set_call(&mut self) {
        let info = self.account.map(|_| {
            let others: Vec<_> = self.here.iter().map(|name| member(name)).collect();
            call("!r:x", &others)
        });
        let check = self.people.set_call(self.account.zip(info.as_ref()));
        // `call-devices` (or `call-started`, `call-ended`): plugins ask again.
        self.told = self.people.known().clone();
        self.ask(check);
    }

    /// Asks `diddy-core`, which answers with what is on the device at some point from now.
    fn ask(&mut self, check: Option<Check>) {
        let Some(check) = check else {
            return;
        };
        let has = |device: &&CallDevice| self.keys.contains(device.device_id.as_str());
        let answer = CallPeople {
            names: check
                .users
                .iter()
                .map(|user| (user.clone(), "name".to_owned()))
                .collect(),
            encrypted: check.devices.iter().filter(has).cloned().collect(),
        };
        self.checks.push((check, answer));
    }

    fn offered(&self, name: &str) -> bool {
        self.people.known().encrypted.contains(&member(name))
    }

    /// Whether the keys of `name` can be had: they are here, or the server has them.
    fn obtainable(&self, name: &str) -> bool {
        self.keys.contains(name) || name != "c"
    }
}

impl Model for Lobby {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            people: People::default(),
            account: Some("first"),
            here: BTreeSet::new(),
            keys: BTreeSet::from(["a"]),
            checks: Vec::new(),
            lookups: Vec::new(),
            told: CallPeople::default(),
            lookup_count: BTreeMap::new(),
            moves: 0,
            switches: 0,
            arrivals: 0,
        };
        state.set_call();
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        // Something new while at most one question is open: two answers can overtake each
        // other, more only multiply the states.
        if s.checks.len() < 2 {
            if s.moves < 3 {
                for name in NAMES {
                    actions.push(if s.here.contains(name) {
                        Action::Leave(name)
                    } else {
                        Action::Join(name)
                    });
                }
            }
            if s.switches < 1 {
                actions.push(Action::Switch);
            }
            if s.arrivals < 1 && !s.keys.contains("c") {
                actions.push(Action::KeysArrive);
            }
        }
        actions.extend((0..s.checks.len()).map(Action::Answer));
        actions.extend((0..s.lookups.len()).map(Action::LookedUp));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(_) | Action::LookedUp(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Join(name) => {
                s.moves += 1;
                s.here.insert(name);
                s.set_call();
            }
            Action::Leave(name) => {
                s.moves += 1;
                s.here.remove(name);
                s.lookup_count.remove(name);
                s.set_call();
            }
            Action::Switch => {
                s.switches += 1;
                s.account = Some("second");
                // Its crypto store knows nobody yet.
                s.keys.clear();
                s.lookup_count.clear();
                s.set_call();
            }
            Action::KeysArrive => {
                s.arrivals += 1;
                s.keys.insert("c");
                let check = s.people.recheck();
                s.ask(check);
            }
            Action::Answer(ix) => {
                let (check, answer) = s.checks.remove(ix);
                let (changed, lookup) = s.people.answered(&check, answer);
                if changed {
                    // `call-devices` again.
                    s.told = s.people.known().clone();
                }
                if let Some(lookup) = lookup {
                    for name in NAMES {
                        if lookup.users.contains(&user(name)) {
                            *s.lookup_count.entry(name).or_default() += 1;
                        }
                    }
                    s.lookups.push(lookup);
                }
            }
            Action::LookedUp(ix) => {
                let lookup = s.lookups.remove(ix);
                // What the server has of them is on the device now.
                if lookup.users.contains(&user("b")) && lookup.call == s.people.calls {
                    s.keys.insert("b");
                }
                if lookup.users.contains(&user("a")) && lookup.call == s.people.calls {
                    s.keys.insert("a");
                }
                let check = s.people.looked_up(&lookup);
                s.ask(check);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        (self.rules)()
    }
}

fn only_people_in_the_call() -> Rule<Lobby> {
    Rule::always(
        "only devices and names of the call are known",
        "□ (offered(d) ⇒ d ∈ call ∧ keys(d)) ∧ □ (named(u) ⇒ u ∈ call)",
        |_, s: &State| {
            let known = s.people.known();
            known.encrypted.iter().all(|d| {
                s.here.contains(d.device_id.as_str()) && s.keys.contains(d.device_id.as_str())
            }) && known
                .names
                .keys()
                .all(|named| *named == user("me") || s.here.iter().any(|name| user(name) == *named))
        },
    )
}

fn earlier_calls_say_nothing() -> Rule<Lobby> {
    Rule::step(
        "an answer about an earlier call changes nothing",
        "□ (answer(q) ∧ call(q) ≠ call ⇒ known′ = known)",
        |_, s: &State, action, next: &State| match *action {
            Action::Answer(ix) if s.checks[ix].0.call != s.people.calls => {
                next.people.known() == s.people.known() && next.lookups.len() == s.lookups.len()
            }
            _ => true,
        },
    )
}

fn looked_up_once() -> Rule<Lobby> {
    Rule::always(
        "nobody's keys are looked up twice while they stay",
        "□ (lookups(u) ≤ 1)",
        |_, s: &State| s.lookup_count.values().all(|count| *count <= 1),
    )
}

fn everybody_is_found() -> Rule<Lobby> {
    Rule::settled(
        "in the end every device with keys to be had is offered",
        "◇□ (d ∈ call ∧ obtainable(d) ⇒ offered(d))",
        |_, s: &State| {
            s.here
                .iter()
                .all(|name| !s.obtainable(name) || s.offered(name))
        },
    )
}

fn everybody_is_named() -> Rule<Lobby> {
    Rule::settled(
        "in the end everybody in the call has a name",
        "◇□ (u ∈ call ⇒ named(u))",
        |_, s: &State| {
            s.here
                .iter()
                .all(|name| s.people.known().names.contains_key(&user(name)))
        },
    )
}

fn plugins_hear_of_it() -> Rule<Lobby> {
    Rule::settled(
        "in the end plugins have heard of what is known",
        "◇□ (told = known)",
        |_, s: &State| s.told == *s.people.known(),
    )
}

fn keys_of_the_server_reach_plugins() -> Rule<Lobby> {
    Rule::possible(
        "keys that had to be looked up are offered",
        "∃◇ offered(b)",
        |_, s: &State| s.offered("b"),
    )
}

#[test]
fn what_plugins_can_ask_follows_the_call() {
    check(&Lobby {
        rules: || {
            vec![
                only_people_in_the_call(),
                earlier_calls_say_nothing(),
                looked_up_once(),
                everybody_is_found(),
                everybody_is_named(),
                plugins_hear_of_it(),
                keys_of_the_server_reach_plugins(),
            ]
        },
    });
}
