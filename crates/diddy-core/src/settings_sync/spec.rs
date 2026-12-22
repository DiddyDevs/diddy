//! Shared settings stay the same on all devices, in every order in which the devices change them,
//! read the account, write it and hear of each other's writes.
//!
//! The account has no "write only if unchanged": two devices that read at the same time write
//! over each other. The run of a device is `reconcile` of the UI's `settings_sync.rs`, cut where
//! it waits for the server.

use diddy_spec::{Model, Rule, check};

use super::*;

const DEVICES: usize = 2;
const KEYS: [&str; 2] = ["hour24_clock", "date_format"];

struct Sharing {
    /// How often a setting is changed, on all devices together.
    changes: u8,
    /// The devices were set up differently before they shared for the first time.
    set_up_apart: bool,
    rules: fn() -> Vec<Rule<Sharing>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Run {
    #[default]
    Idle,
    /// The account's content is here.
    Read(Value),
    /// Merged; this has to be written.
    Write(Value),
}

#[derive(Clone, Debug, Default)]
struct Device {
    values: Values,
    at: Stamps,
    run: Run,
    /// Something changed here or in the account: run (again).
    again: bool,
}

#[derive(Clone, Debug)]
struct State {
    account: Value,
    devices: Vec<Device>,
    /// The newest change of each setting: its stamp and value, or all of them if two devices gave
    /// the same stamp.
    newest: BTreeMap<String, (u64, Vec<Value>)>,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Change(usize, &'static str),
    Read(usize),
    Merge(usize),
    Write(usize),
}

impl Model for Sharing {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let defaults: Values = KEYS
            .map(|key| (key.to_owned(), json!("default")))
            .into_iter()
            .collect();
        let mut state = State {
            account: Value::Null,
            devices: Vec::new(),
            newest: BTreeMap::new(),
            changes: 0,
        };
        for device in 0..DEVICES {
            let mut values = defaults.clone();
            if self.set_up_apart {
                values.insert(KEYS[0].into(), json!(format!("set up on {device}")));
            }
            state.devices.push(Device {
                at: initial_stamps(&values, &defaults),
                values,
                run: Run::Idle,
                again: true,
            });
        }
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for (i, device) in s.devices.iter().enumerate() {
            if s.changes < self.changes {
                actions.extend(KEYS.map(|key| Action::Change(i, key)));
            }
            match device.run {
                Run::Idle if device.again => actions.push(Action::Read(i)),
                Run::Idle => {}
                Run::Read(_) => actions.push(Action::Merge(i)),
                Run::Write(_) => actions.push(Action::Write(i)),
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Change(..))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Change(i, key) => {
                s.changes += 1;
                // The second device's clock is behind.
                let now = 1000 * (DEVICES - i) as u64 + u64::from(s.changes);
                let device = &mut s.devices[i];
                let before = device.values.clone();
                let value = json!(format!("change {}", s.changes));
                device.values.insert(key.into(), value.clone());
                device.at = stamp_changes(&before, &device.values, &device.at, now);
                device.again = true;
                let at = device.at[key];
                let newest = s.newest.entry(key.into()).or_default();
                if at > newest.0 {
                    *newest = (at, Vec::new());
                }
                if at == newest.0 {
                    newest.1.push(value);
                }
            }
            Action::Read(i) => {
                s.devices[i].again = false;
                s.devices[i].run = Run::Read(s.account.clone());
            }
            Action::Merge(i) => {
                let device = &mut s.devices[i];
                let Run::Read(content) = std::mem::take(&mut device.run) else {
                    unreachable!("Merge follows Read");
                };
                let merged = merge(&device.values, &device.at, &content);
                device.at = merged.at;
                device.values.extend(merged.apply);
                if let Some(content) = merged.write {
                    device.run = Run::Write(content);
                }
            }
            Action::Write(i) => {
                if let Run::Write(content) = std::mem::take(&mut s.devices[i].run) {
                    s.account = content;
                }
                // Sync tells everybody, the writer as well.
                for device in &mut s.devices {
                    device.again = true;
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        (self.rules)()
    }

    fn show(&self, s: &State) -> String {
        let devices = s
            .devices
            .iter()
            .map(|d| json!([d.values, d.at]).to_string());
        let devices = devices.collect::<Vec<_>>().join(", ");
        format!("account {}, devices {devices}", s.account)
    }
}

/// `value_d(k)` and `at_d(k)` are a setting `k` on the device `d` and the stamp of its last change.
fn all_the_same() -> Rule<Sharing> {
    Rule::settled(
        "all devices have the same settings",
        "◇□ ∀ d, e, k: value_d(k) = value_e(k)",
        |_, s: &State| s.devices.iter().all(|d| d.values == s.devices[0].values),
    )
}

fn newest_wins() -> Rule<Sharing> {
    Rule::settled(
        "the newest change of each setting wins",
        "◇□ ∀ d, k: value_d(k) ∈ value(argmax_at change(k))",
        |_, s: &State| {
            s.devices.iter().all(|device| {
                let mut newest = s.newest.iter();
                newest.all(|(key, (_, values))| values.contains(&device.values[key]))
            })
        },
    )
}

fn never_older() -> Rule<Sharing> {
    Rule::step(
        "no device goes back to an older change",
        "□ ∀ d, k: at′_d(k) ≥ at_d(k)",
        |_, before: &State, _, after: &State| {
            let mut pairs = before.devices.iter().zip(&after.devices);
            pairs.all(|(old, new)| old.at.iter().all(|(key, at)| new.at.get(key) >= Some(at)))
        },
    )
}

fn newer_than_replaced() -> Rule<Sharing> {
    Rule::step(
        "a change is newer than what it replaces",
        "□ (a = change(d, k) ∧ value_d(k) = value_account(k) ⇒ at′_d(k) > at_account(k))",
        |_, before: &State, action, after: &State| {
            let Action::Change(device, key) = *action else {
                return true;
            };
            let account = Shared::from_content(&before.account);
            // Every change has another value, so the same one means: seen.
            account.values.get(key) != before.devices[device].values.get(key)
                || after.devices[device].at.get(key) > account.at.get(key)
        },
    )
}

fn overwritten() -> Rule<Sharing> {
    Rule::possible(
        "a write takes back another one",
        "∃◇ ∃ k: at_account(k) < at_d(k) ∧ d has written k",
        |_, s: &State| {
            // Both changed something else, both are done, and one change is gone for now.
            let account = Shared::from_content(&s.account);
            s.changes == 2
                && s.newest.len() == 2
                && account.at.len() == 1
                && s.devices.iter().all(|d| d.run == Run::Idle && d.again)
        },
    )
}

#[test]
fn two_devices_change_settings() {
    check(&Sharing {
        changes: 3,
        set_up_apart: false,
        rules: || {
            vec![
                all_the_same().known_gap("a tie between two stamps is never settled"),
                newest_wins(),
                never_older(),
                newer_than_replaced(),
                overwritten(),
            ]
        },
    });
}

#[test]
fn two_devices_that_were_set_up_apart_share_for_the_first_time() {
    check(&Sharing {
        changes: 1,
        set_up_apart: true,
        rules: || {
            vec![
                all_the_same().known_gap("a tie between two stamps is never settled"),
                newest_wins(),
                never_older(),
                newer_than_replaced(),
            ]
        },
    });
}
