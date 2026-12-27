//! Our key while others come and go and messages to them are slow or lost, and the keys of
//! somebody else whose messages and membership arrive in any order, forged ones among them.

use diddy_spec::{Model, Rule, check};

use super::*;

const NAMES: [&str; 3] = ["ava", "ben", "cleo"];

fn at(now: Duration) -> Now {
    Now {
        running: now,
        wall_ms: 0,
    }
}

fn us() -> Us {
    Us {
        room_id: "!room".to_owned(),
        member_id: "us".to_owned(),
        device: device("us", "DEVICE"),
    }
}

fn device(user_id: &str, device_id: &str) -> DeviceAddress {
    DeviceAddress {
        user_id: user_id.to_owned(),
        device_id: device_id.to_owned(),
    }
}

fn member(user_id: &str) -> Member {
    Member {
        id: format!("{user_id}'s"),
        user_id: user_id.to_owned(),
        device_id: Some("DEVICE".to_owned()),
        format: Format::Sticky,
        event_id: String::new(),
        slot_id: String::new(),
        joined_at_ms: 0,
        expires_at_ms: None,
        transports: vec![crate::port::Transport {
            url: None,
            service_url: Some("https://example.org".to_owned()),
            server_name: None,
        }],
        intent: None,
        key_type: names::KEY,
    }
}

/// Different for each rotation, and simple to look up.
fn key(number: u32) -> MediaKey {
    let mut bytes = vec![0; 32];
    bytes[0] = number.to_le_bytes()[0];
    MediaKey(bytes)
}

struct Call {
    people: usize,
    /// How many are in the call when we join.
    there: usize,
    /// How often each of them may come or go.
    moves: u8,
    losses: u8,
    /// How often time passes although nothing is due or messages are still on their way.
    waits: u8,
}

#[derive(Clone, Debug, Default)]
struct Person {
    is_in: bool,
    moves: u8,
    keys: BTreeSet<u8>,
}

#[derive(Clone, Debug)]
struct Message {
    id: SendId,
    index: u8,
    to: Vec<DeviceAddress>,
}

#[derive(Clone, Debug)]
struct State {
    ours: OurKeys,
    now: Duration,
    people: Vec<Person>,
    on_the_way: Vec<Message>,
    lost: u8,
    waits: u8,
    set: BTreeSet<u8>,
    sent: BTreeSet<u8>,
    /// Keys that were made while nobody else was in the call.
    made_alone: BTreeSet<u8>,
    used: Option<u8>,
}

#[derive(Clone, Debug)]
enum Action {
    Move(usize),
    /// With whom the message does not reach.
    Arrive(usize, Option<DeviceAddress>),
    Clock,
    /// The clock is faster than the messages.
    SlowMessages,
    Wait,
}

fn run(s: &mut State, act: impl FnOnce(&mut OurKeys, Now) -> Vec<KeyStep>) {
    for step in act(&mut s.ours, at(s.now)) {
        match step {
            KeyStep::Set { index, .. } => {
                s.set.insert(index);
                if s.people.iter().all(|person| !person.is_in) {
                    s.made_alone.insert(index);
                }
            }
            KeyStep::Use { index, .. } => s.used = Some(index),
            KeyStep::Send {
                id, content, to, ..
            } => {
                let (index, _) = read_key(&content.0).expect("a key");
                s.sent.insert(index);
                s.on_the_way.push(Message { id, index, to });
            }
        }
    }
}

fn tell_members(s: &mut State) {
    let people = s.people.iter().zip(NAMES);
    let members: Vec<_> = people
        .filter(|(person, _)| person.is_in)
        .map(|(_, name)| member(name))
        .collect();
    run(s, |ours, now| ours.members(&members, now));
}

impl Model for Call {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            ours: OurKeys::new(true, us(), key, at(Duration::ZERO)),
            now: Duration::ZERO,
            people: vec![Person::default(); self.people],
            on_the_way: Vec::new(),
            lost: 0,
            waits: 0,
            set: BTreeSet::new(),
            sent: BTreeSet::new(),
            made_alone: BTreeSet::new(),
            used: None,
        };
        for person in &mut state.people[..self.there] {
            person.is_in = true;
        }
        run(&mut state, |ours, _| {
            ours.identities(BTreeSet::from(["us:DEVICE".to_owned()]))
        });
        tell_members(&mut state);
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for (index, person) in s.people.iter().enumerate() {
            if person.moves < self.moves {
                actions.push(Action::Move(index));
            }
        }
        for (index, message) in s.on_the_way.iter().enumerate() {
            actions.push(Action::Arrive(index, None));
            if s.lost < self.losses {
                let to = message.to.iter().cloned();
                actions.extend(to.map(|to| Action::Arrive(index, Some(to))));
            }
        }
        if s.ours.next_change().is_some() && s.on_the_way.is_empty() {
            actions.push(Action::Clock);
        }
        if s.waits < self.waits {
            actions.push(Action::Wait);
            if !s.on_the_way.is_empty() {
                actions.push(Action::SlowMessages);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Arrive(_, None) | Action::Clock)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Move(index) => {
                let person = &mut s.people[*index];
                person.is_in = !person.is_in;
                person.moves += 1;
                tell_members(s);
            }
            Action::Arrive(index, but) => {
                let message = s.on_the_way.remove(*index);
                for to in &message.to {
                    let person = NAMES.iter().position(|name| *name == to.user_id);
                    if but.as_ref() != Some(to) {
                        let person = person.expect("one of them");
                        s.people[person].keys.insert(message.index);
                    }
                }
                s.lost += u8::from(but.is_some());
                let failed = but.iter().cloned().collect();
                let result = Ok(Reply::Delivered { failed });
                run(s, |ours, now| ours.answer(message.id, result, now));
            }
            Action::Clock | Action::SlowMessages => {
                s.waits += u8::from(matches!(action, Action::SlowMessages));
                s.now = s.ours.next_change().unwrap_or(s.now).max(s.now);
                run(s, OurKeys::time);
            }
            Action::Wait => {
                s.waits += 1;
                s.now += SENT_WITHIN;
                run(s, OurKeys::time);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "a new key is used once its time has come, whatever else happens",
                "◇□ (used = newest)",
                |_, s: &State| {
                    let newest = s.ours.0.as_ref().map(|ours| ours.newest.index());
                    s.used == newest
                },
            ),
            Rule::settled(
                "whoever has left cannot listen on",
                "◇□ (∀ p: ¬in(p) ⇒ used ∉ keys(p))",
                |_, s: &State| {
                    let mut gone = s.people.iter().filter(|person| !person.is_in);
                    gone.all(|person| s.used.is_none_or(|used| !person.keys.contains(&used)))
                },
            ),
            Rule::settled(
                "whoever is in the call can hear us",
                "◇□ (∀ p: in(p) ⇒ used ∈ keys(p))",
                |_, s: &State| {
                    let mut there = s.people.iter().filter(|person| person.is_in);
                    there.all(|person| s.used.is_some_and(|used| person.keys.contains(&used)))
                },
            ),
            Rule::always(
                "we encrypt only with a key that is set",
                "□ (used ∈ set)",
                |_, s: &State| s.used.is_some_and(|used| s.set.contains(&used)),
            ),
            Rule::always(
                "others were sent the key we use, if there were any",
                "□ (used ∈ sent ∪ made_alone)",
                |_, s: &State| {
                    s.used
                        .is_some_and(|used| s.sent.contains(&used) || s.made_alone.contains(&used))
                },
            ),
            Rule::step(
                "nobody loses us when the key changes",
                "□ (used′ ≠ used ⇒ ∀ p: in(p) ∧ used ∈ keys(p) ∧ lost = 0 ∧ in time ⇒ used′ ∈ keys(p))",
                |_, before: &State, _, after: &State| {
                    // Sending that takes too long does not hold up the change.
                    let made_at = after.ours.0.as_ref().map(|ours| ours.in_use.made_at);
                    let in_time = made_at.is_some_and(|made| after.now < made + SENT_WITHIN);
                    let (Some(old), Some(new)) = (before.used, after.used) else {
                        return true;
                    };
                    old == new
                        || after.lost > 0
                        || !in_time
                        || !after.people.iter().any(|person| {
                            person.is_in
                                && person.moves == 0
                                && person.keys.contains(&old)
                                && !person.keys.contains(&new)
                        })
                },
            ),
            Rule::possible(
                "the key changes twice",
                "∃◇ (used = 2)",
                |_, s: &State| s.used == Some(2),
            ),
        ]
    }
}

#[test]
fn our_key_follows_who_is_in_the_call() {
    check(&Call {
        people: 3,
        there: 2,
        moves: 2,
        losses: 0,
        waits: 1,
    });
}

#[test]
fn our_key_reaches_everybody_although_messages_are_lost() {
    check(&Call {
        people: 2,
        there: 1,
        moves: 2,
        losses: 1,
        waits: 1,
    });
}

/// Ava's keys as we hear of them.
struct Ava;

const TRUE_KEYS: [(u8, u8); 2] = [(0, 1), (1, 2)];
const FORGED: u8 = 9;

#[derive(Clone, Debug)]
struct Heard {
    theirs: TheirKeys,
    is_in: bool,
    moves: u8,
    /// True keys, then forged ones.
    still_to_come: Vec<(KeyMessage, u8, bool)>,
    arrived: BTreeMap<u8, u8>,
    installed: BTreeMap<u8, u8>,
}

#[derive(Clone, Debug)]
enum HeardAction {
    Move,
    Arrive(usize),
}

fn message(sender: &str, from: Result<&str, KeyRefusal>, index: u8, first: u8) -> KeyMessage {
    let mut bytes = [0; 32];
    bytes[0] = first;
    KeyMessage {
        sender: sender.to_owned(),
        from: from.map(str::to_owned),
        content: SecretContent(json!({
            "room_id": "!room",
            "member_id": "ava's",
            "media_key": {
                "index": index,
                "key": general_purpose::STANDARD.encode(bytes),
            },
        })),
    }
}

impl Model for Ava {
    type State = Heard;
    type Action = HeardAction;

    fn start(&self) -> Heard {
        let true_keys = TRUE_KEYS.map(|(index, first)| {
            let message = message("ava", Ok("DEVICE"), index, first);
            (message, first, true)
        });
        let forged = [
            message("mallory", Ok("DEVICE"), 0, FORGED),
            message("ava", Ok("STOLEN"), 0, FORGED),
            message("ava", Err(KeyRefusal::Cleartext), 1, FORGED),
        ];
        let forged = forged.map(|message| (message, FORGED, false));
        Heard {
            theirs: TheirKeys::new(true, us()),
            is_in: false,
            moves: 0,
            still_to_come: true_keys.into_iter().chain(forged).collect(),
            arrived: BTreeMap::new(),
            installed: BTreeMap::new(),
        }
    }

    fn actions(&self, s: &Heard) -> Vec<HeardAction> {
        let mut actions: Vec<_> = (0..s.still_to_come.len())
            .map(HeardAction::Arrive)
            .collect();
        // Comes, lapses and comes back.
        if s.moves < 3 {
            actions.push(HeardAction::Move);
        }
        actions
    }

    fn must_happen(&self, _: &HeardAction) -> bool {
        true
    }

    fn apply(&self, s: &mut Heard, action: &HeardAction) {
        let now = at(Duration::ZERO);
        let steps = match action {
            HeardAction::Move => {
                s.moves += 1;
                s.is_in = !s.is_in;
                let members: Vec<_> = s.is_in.then(|| member("ava")).into_iter().collect();
                s.theirs.members(&members, now)
            }
            HeardAction::Arrive(index) => {
                let (message, first, is_true) = s.still_to_come.remove(*index);
                if is_true {
                    let index = message.content.0["media_key"]["index"].as_u64();
                    let index = index.and_then(|index| u8::try_from(index).ok());
                    s.arrived.insert(index.expect("an index"), first);
                }
                s.theirs.receive(&message, now)
            }
        };
        for step in steps {
            if let Output::SetKey { index, key, .. } = step {
                s.installed.insert(index, key.0[0]);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a key is only taken from the device that the member joined with",
                "□ (forged ∉ installed)",
                |_, s: &Heard| !s.installed.values().any(|key| *key == FORGED),
            ),
            Rule::always(
                "whoever sent us their key can be heard",
                "□ (in ⇒ installed = arrived)",
                |_, s: &Heard| !s.is_in || s.installed == s.arrived,
            ),
        ]
    }
}

#[test]
fn their_keys_are_taken_in_any_order() {
    check(&Ava);
}
