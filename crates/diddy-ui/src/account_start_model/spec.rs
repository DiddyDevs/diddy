//! Starting the accounts of the background, in every order in which cores start, waits run out
//! and the user opens or deletes accounts meanwhile.

use diddy_spec::{Model, Rule, check};

use super::*;

const ACCOUNTS: [&str; 3] = ["a", "b", "c"];
const ON_SCREEN: u64 = 0;

struct Starting;

#[derive(Clone, Debug)]
struct State {
    starts: AccountStarts,
    listed: Vec<&'static str>,
    /// The account whose core is being made.
    opening: Option<String>,
    /// The cores that are starting.
    starting: Vec<u64>,
    /// The cores whose wait has not run out.
    timers: Vec<u64>,
    serial: u64,
    /// The accounts with a core, one entry for each core.
    running: Vec<String>,
    /// The user has opened an account.
    opened: bool,
    deleted: bool,
}

#[derive(Clone, Debug)]
enum Action {
    /// The rooms of a core show.
    Rooms(u64),
    Timer(u64),
    /// The core asked for is there, or could not be made.
    Made(bool),
    Open(&'static str),
    Delete(&'static str),
}

fn over(s: &mut State, serial: u64) {
    if s.starts.over(serial) {
        next(s);
    }
}

fn next(s: &mut State) {
    let listed = s.listed.iter().map(ToString::to_string).collect();
    s.opening = s.starts.next(listed);
}

impl Model for Starting {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            starts: AccountStarts::new(ON_SCREEN),
            listed: ACCOUNTS.to_vec(),
            opening: None,
            starting: vec![ON_SCREEN],
            timers: vec![ON_SCREEN],
            serial: ON_SCREEN,
            running: Vec::new(),
            opened: false,
            deleted: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = s.starting.iter().copied().map(Action::Rooms).collect();
        actions.extend(s.timers.iter().copied().map(Action::Timer));
        if s.opening.is_some() {
            actions.extend([true, false].map(Action::Made));
        }
        let idle = |id: &&&str| !s.running.iter().any(|running| running == **id);
        if !s.opened {
            actions.extend(s.listed.iter().filter(idle).map(|id| Action::Open(id)));
        }
        if !s.deleted {
            actions.extend(s.listed.iter().filter(idle).map(|id| Action::Delete(id)));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        // A core may never get as far as its rooms.
        matches!(action, Action::Timer(_) | Action::Made(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Rooms(serial) => {
                s.starting.retain(|starting| starting != serial);
                over(s, *serial);
            }
            Action::Timer(serial) => {
                s.timers.retain(|timer| timer != serial);
                over(s, *serial);
            }
            Action::Made(ok) => {
                let id = s.opening.take().expect("being made");
                let serial = s.serial + 1;
                if *ok && s.starts.started(&id, serial) {
                    s.serial = serial;
                    s.running.push(id);
                    s.starting.push(serial);
                    s.timers.push(serial);
                } else {
                    next(s);
                }
            }
            Action::Open(id) => {
                s.opened = true;
                s.starts.opened(id);
                s.running.push((*id).to_owned());
            }
            Action::Delete(id) => {
                s.deleted = true;
                s.listed.retain(|listed| listed != id);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "discovery stays open while an account is being opened",
                "□ (opening ≠ ∅ ⇒ ¬finished)",
                |_, s: &State| s.opening.is_none() || !s.starts.finished(),
            ),
            Rule::settled(
                "discovery eventually finishes",
                "◇□ finished",
                |_, s: &State| s.starts.finished(),
            ),
            Rule::always(
                "no account runs twice",
                "□ ∀ a: |cores(a)| ≤ 1",
                |_, s: &State| {
                    ACCOUNTS
                        .iter()
                        .all(|id| s.running.iter().filter(|r| r == id).count() <= 1)
                },
            ),
            Rule::always(
                "an account starts only when the one before has started or waited long enough",
                "□ (opening ≠ ∅ ⇒ ¬∃ c: starting(c) ∧ timer(c))",
                |_, s: &State| {
                    s.opening.is_none() || !s.starting.iter().any(|c| s.timers.contains(c))
                },
            ),
            Rule::step(
                "a deleted account is not started",
                "□ (opening′ ≠ opening ⇒ opening′ ∈ listed)",
                |_, before: &State, _, after: &State| {
                    after.opening == before.opening
                        || after
                            .opening
                            .as_ref()
                            .is_none_or(|id| after.listed.iter().any(|listed| listed == id))
                },
            ),
            Rule::settled(
                "every account of the list was started",
                "◇□ (listed ⊆ done)",
                |_, s: &State| {
                    s.listed
                        .iter()
                        .all(|id| s.starts.done.iter().any(|done| done == id))
                },
            ),
            Rule::possible(
                "all accounts run",
                "∃◇ (|running| = |accounts|)",
                |_, s: &State| s.running.len() == ACCOUNTS.len(),
            ),
        ]
    }
}

#[test]
fn background_accounts_start_one_after_another() {
    check(&Starting);
}
