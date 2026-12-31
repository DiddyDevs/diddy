//! The public profile fields end up as the account data says, in every order in which two devices
//! save the profile, change who may see it, and write the fields.

use diddy_spec::{Model, Rule, check};

use super::*;

const DEVICES: usize = 2;

struct Sharing {
    /// How often a person saves a profile or chooses who sees it.
    clicks: usize,
}

#[derive(Clone, Debug, Default)]
enum Run {
    #[default]
    Idle,
    /// Asks the server for the public fields.
    Look,
    /// Reads the account data.
    Read(Publisher),
    /// Writes the fields.
    Write(Publisher, Vec<(&'static str, Option<Value>)>),
}

#[derive(Clone, Debug)]
struct State {
    my_profile: Value,
    sharing: Value,
    fields: Published,
    devices: [Run; DEVICES],
    /// Something changed while the device was at it: it looks again afterwards.
    again: [bool; DEVICES],
    clicks: usize,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Save(usize),
    Choose(usize, Audience),
    Go(usize),
    /// The device quits in the middle and looks again at its next start.
    Restart(usize),
}

impl State {
    fn wanted(&self) -> Published {
        Published::wanted("@me:x", &self.my_profile, &self.sharing)
    }

    fn publish(&mut self, device: usize) {
        if matches!(self.devices[device], Run::Idle) {
            self.devices[device] = Run::Look;
        } else {
            self.again[device] = true;
        }
    }

    fn go(&mut self, device: usize) {
        self.devices[device] = match std::mem::take(&mut self.devices[device]) {
            Run::Idle => Run::Idle,
            Run::Look => Run::Read(Publisher::new(self.fields.clone())),
            Run::Read(mut publisher) => {
                let changes = publisher.next(self.wanted());
                if !changes.is_empty() {
                    Run::Write(publisher, changes)
                } else if std::mem::take(&mut self.again[device]) {
                    Run::Look
                } else {
                    Run::Idle
                }
            }
            Run::Write(publisher, changes) => {
                for (field, value) in changes {
                    match field {
                        PROFILE_FIELD => self.fields.profile = value,
                        _ => self.fields.badges = value,
                    }
                }
                Run::Read(publisher)
            }
        };
    }
}

impl Model for Sharing {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            my_profile: Value::Null,
            sharing: Value::Null,
            fields: Published::default(),
            devices: Default::default(),
            again: [false; DEVICES],
            clicks: 0,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for device in 0..DEVICES {
            if !matches!(state.devices[device], Run::Idle) {
                actions.push(Action::Go(device));
                actions.push(Action::Restart(device));
            }
            if state.clicks < self.clicks {
                actions.push(Action::Save(device));
                actions.push(Action::Choose(device, Audience::Everyone));
                actions.push(Action::Choose(device, Audience::Nobody));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Go(_))
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Save(device) => {
                state.clicks += 1;
                let bio = format!("profile {}", state.clicks);
                state.my_profile = json!({ "v": 1, "profile": { "v": 1, "bio": bio } });
                state.publish(device);
            }
            Action::Choose(device, audience) => {
                state.clicks += 1;
                if let Some(next) = audience.put_into(&state.sharing) {
                    state.sharing = next;
                }
                state.publish(device);
            }
            Action::Go(device) => state.go(device),
            Action::Restart(device) => {
                state.devices[device] = Run::Look;
                state.again[device] = false;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the public fields are what the account data asks for",
                "◇□ fields = wanted(account)",
                |_, s: &State| s.fields == s.wanted(),
            ),
            Rule::settled(
                "nothing stays public for nobody",
                "◇□ (audience = nobody ⇒ fields = ∅)",
                |_, s: &State| {
                    Audience::of(&s.sharing) != Audience::Nobody || s.fields == Published::default()
                },
            ),
            Rule::possible(
                "a device writes what is already out of date",
                "∃◇ ∃ d: run_d = write(p) ∧ p ≠ wanted(account)",
                |_, s: &State| {
                    let wanted = s.wanted();
                    let mut runs = s.devices.iter();
                    runs.any(|run| matches!(run, Run::Write(p, _) if p.there != wanted))
                },
            ),
        ]
    }
}

#[test]
fn two_devices_share_a_profile() {
    check(&Sharing { clicks: 3 });
}
