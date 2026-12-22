//! The soundboards of all devices stay the same, in every order in which sounds are added and
//! removed, the account is read and written and the devices hear of each other's writes.
//!
//! The run of a device is [`Core::sync_soundboard`] and `reconcile` of the UI's
//! `soundboard_sync.rs`, cut where they wait for the server.

use std::collections::BTreeSet;

use diddy_spec::{Model, Rule, check};

use super::*;

const NOW: u64 = 1_700_000_000_000;
const DEVICES: usize = 2;
const PATHS: [&str; 2] = ["/media/sounds/x.mp3", "/media/sounds/y.mp3"];
/// The first device has had this one since before there was a sync.
const UNKNOWN: &str = "/media/sounds/z.mp3";

struct Boards {
    /// Sounds are only added, never removed.
    only_added: bool,
    changes: u8,
    rules: fn() -> Vec<Rule<Boards>>,
}

#[derive(Clone, Debug, Default)]
enum Run {
    #[default]
    Idle,
    /// Read the account and joined it with the changes made here: this has to be written.
    Write { sent: SoundList, next: SoundList },
    /// Written: read again, whether somebody wrote in between.
    ReadAgain { sent: SoundList, next: SoundList },
    /// Somebody did: the merge has to be written.
    WriteAgain { sent: SoundList, merged: SoundList },
    /// The account is done, the library is next.
    Follow { sent: SoundList, account: SoundList },
}

#[derive(Clone, Debug, Default)]
struct Device {
    /// The paths in the library.
    library: BTreeSet<&'static str>,
    pending: SoundList,
    run: Run,
    again: bool,
}

#[derive(Clone, Debug)]
struct State {
    account: SoundList,
    devices: Vec<Device>,
    /// What the user did last with each sound: whether it should be there.
    last: BTreeMap<&'static str, bool>,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Add(usize, &'static str),
    Remove(usize, &'static str),
    /// The next part of the device's run.
    Go(usize),
}

impl State {
    fn now(&self) -> u64 {
        NOW + u64::from(self.changes)
    }

    fn write(&mut self, list: SoundList) {
        self.account = list;
        // Sync tells everybody, the writer as well.
        for device in &mut self.devices {
            device.again = true;
        }
    }

    fn go(&mut self, i: usize) {
        let now = self.now();
        match std::mem::take(&mut self.devices[i].run) {
            Run::Idle => {
                let device = &mut self.devices[i];
                device.again = false;
                let sent = device.pending.clone();
                let local: Vec<_> = device
                    .library
                    .iter()
                    .map(|&p| (p.into(), p.into()))
                    .collect();
                let next = self.account.with_changes(&sent, now);
                let next = next.with_unknown(&local, now);
                device.run = if next == self.account {
                    Run::Follow {
                        sent,
                        account: next,
                    }
                } else {
                    Run::Write { sent, next }
                };
            }
            Run::Write { sent, next } => {
                self.write(next.clone());
                self.devices[i].run = Run::ReadAgain { sent, next };
            }
            Run::ReadAgain { sent, next } => {
                let merged = self.account.merge(&next, now);
                self.devices[i].run = if merged == self.account {
                    Run::Follow {
                        sent,
                        account: merged,
                    }
                } else {
                    Run::WriteAgain { sent, merged }
                };
            }
            Run::WriteAgain { sent, merged } => {
                self.write(merged.clone());
                self.devices[i].run = Run::Follow {
                    sent,
                    account: merged,
                };
            }
            Run::Follow { sent, account } => {
                let device = &mut self.devices[i];
                device.pending = device.pending.without(&sent);
                let list = account.with_changes(&device.pending, now);
                let library = device.library.iter();
                let clips: Vec<_> = library
                    .map(|&path| LocalSound {
                        id: path,
                        name: path.into(),
                        path: Some(path.into()),
                    })
                    .collect();
                let plan = list.plan(&clips);
                for path in plan.remove {
                    device.library.remove(path);
                }
                for sound in plan.download {
                    let path = PATHS
                        .into_iter()
                        .chain([UNKNOWN])
                        .find(|&path| path == sound.path);
                    device.library.insert(path.expect("one of ours"));
                }
            }
        }
    }
}

impl Model for Boards {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        // Both devices have the first sound, and so has the account.
        let mut account = SoundList::default();
        account.add(PATHS[0], PATHS[0], NOW);
        let device = Device {
            library: BTreeSet::from([PATHS[0]]),
            ..Device::default()
        };
        let mut devices = vec![device; DEVICES];
        devices[0].library.insert(UNKNOWN);
        devices[0].again = true;
        State {
            account,
            devices,
            last: BTreeMap::from([(PATHS[0], true), (UNKNOWN, true)]),
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for (i, device) in s.devices.iter().enumerate() {
            if s.changes < self.changes {
                for path in PATHS {
                    if !device.library.contains(path) {
                        actions.push(Action::Add(i, path));
                    } else if !self.only_added {
                        actions.push(Action::Remove(i, path));
                    }
                }
            }
            if device.again || !matches!(device.run, Run::Idle) {
                actions.push(Action::Go(i));
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Go(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        if !matches!(action, Action::Go(_)) {
            s.changes += 1;
        }
        let now = s.now();
        match *action {
            Action::Add(i, path) => {
                let device = &mut s.devices[i];
                device.library.insert(path);
                device.pending.add(path, path, now);
                device.again = true;
                s.last.insert(path, true);
            }
            Action::Remove(i, path) => {
                let device = &mut s.devices[i];
                device.library.remove(path);
                device.pending.remove(path, now);
                device.again = true;
                s.last.insert(path, false);
            }
            Action::Go(i) => s.go(i),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        (self.rules)()
    }

    fn describe(&self, s: &State, action: &Action) -> String {
        let Action::Go(i) = *action else {
            return format!("{action:?}");
        };
        let part = match s.devices[i].run {
            Run::Idle => "reads the account",
            Run::Write { .. } => "writes its changes",
            Run::ReadAgain { .. } => "reads the account again",
            Run::WriteAgain { .. } => "writes the merge",
            Run::Follow { .. } => "brings its library in step",
        };
        format!("{i} {part}")
    }

    fn show(&self, s: &State) -> String {
        let libraries: Vec<_> = s.devices.iter().map(|device| &device.library).collect();
        format!("libraries {libraries:?}, wanted {:?}", s.last)
    }
}

/// `library_d` are the sounds on the device `d`.
fn all_the_same() -> Rule<Boards> {
    Rule::settled(
        "all devices have the same sounds",
        "◇□ ∀ d: library_d = {p : account has p}",
        |_, s: &State| {
            let account = s.account.sounds.iter().map(|sound| sound.path.as_str());
            let account: BTreeSet<_> = account.collect();
            s.devices.iter().all(|device| device.library == account)
        },
    )
}

fn as_the_user_left_it() -> Rule<Boards> {
    Rule::settled(
        "what was added stays and what was removed stays away",
        "◇□ ∀ d, p: p ∈ library_d ⇔ last(p) = add",
        |_, s: &State| {
            s.devices.iter().all(|device| {
                let mut last = s.last.iter();
                last.all(|(path, wanted)| device.library.contains(path) == *wanted)
            })
        },
    )
}

fn nothing_left_to_send() -> Rule<Boards> {
    Rule::settled(
        "the account gets every change",
        "◇□ ∀ d: pending_d = ∅",
        |_, s: &State| s.devices.iter().all(|d| d.pending == SoundList::default()),
    )
}

#[test]
fn sounds_added_on_two_devices() {
    check(&Boards {
        only_added: true,
        changes: 2,
        rules: || {
            vec![
                all_the_same(),
                as_the_user_left_it(),
                nothing_left_to_send(),
            ]
        },
    });
}

#[test]
fn sounds_added_and_removed_on_two_devices() {
    check(&Boards {
        only_added: false,
        changes: 2,
        rules: || {
            vec![
                all_the_same(),
                as_the_user_left_it().known_gap("a removal is lost when two devices write at once"),
                nothing_left_to_send(),
            ]
        },
    });
}
