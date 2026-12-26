//! The options room upkeep of one space, in every order in which the admin's
//! changes, sync, the server's answers, the waits, a restart and time can come.
//! The steps call [`SpaceSurvey`] and [`RunSchedule`]; reading the store,
//! asking and joining are as the service does them.
//!
//! The space has an ordinary room the user is not in. An admin may add an
//! options room, which the server's `/hierarchy` can list late, or rename the
//! ordinary room into one; a join may fail once.

use std::collections::BTreeSet;

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::options_rooms::RunSchedule;

const SPACE: &str = "!space";
/// The child the space has from the start.
const OLD: &str = "!old";
/// The options room an admin adds.
const NEW: &str = "!new";
const START: u64 = 10 * MAX_AGE_MS;

struct Upkeep;

/// A run between its look at the store and the answer it acts on.
#[derive(Clone, Debug)]
struct Request {
    asked: Vec<OpenChild>,
    /// What the server listed, once it has answered: (room, is a Diddy room).
    answer: Option<Vec<(&'static str, bool)>>,
}

#[derive(Clone, Debug)]
struct State {
    clock: u64,
    // The server.
    renamed: bool,
    added: Option<u64>,
    listed: bool,
    // The device.
    off: bool,
    synced: bool,
    survey: SpaceSurvey,
    schedule: RunSchedule,
    waits: u8,
    runs: u8,
    request: Option<Request>,
    joined: BTreeSet<&'static str>,
    // What may still happen.
    quit: bool,
    failed: bool,
    settled: bool,
    aged: bool,
    /// The ten minute check is due.
    recheck: bool,
    // What the spec remembers by itself, to judge the requests.
    spoken_of: BTreeSet<&'static str>,
    spoken_at: u64,
    diddy_seen: BTreeSet<&'static str>,
    /// Added while the app was off.
    added_offline: bool,
    /// A run after a start found nothing to ask.
    quiet_start: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Action {
    Add,
    Rename,
    ServerLists,
    Sync,
    Due,
    Serve,
    Arrive,
    JoinFails,
    Recheck,
    Quit,
    Launch,
    /// Enough time for a new child to count as old.
    Settle,
    /// A day.
    Age,
}

fn changed(state: &mut State) {
    if state.schedule.changed() {
        state.waits += 1;
    }
}

/// A run begins: it looks at the store and either asks or is over at once.
fn run(state: &mut State) {
    state.runs += 1;
    loop {
        let mut open = Vec::new();
        for (id, sent) in [(OLD, Some(0)), (NEW, state.added.filter(|_| state.synced))] {
            if let Some(sent) = sent
                && !state.joined.contains(id)
            {
                open.push(OpenChild {
                    id: id.into(),
                    sent,
                    invited: false,
                });
            }
        }
        let wanted = |id: &str| !state.joined.contains(id);
        if state.survey.must_ask(SPACE, &open, wanted, state.clock) {
            state.request = Some(Request {
                asked: open,
                answer: None,
            });
            return;
        }
        state.quiet_start |= state.quit;
        if !state.schedule.finished() {
            state.runs -= 1;
            return;
        }
    }
}

fn arrive(state: &mut State, join: bool) {
    let Some(Request {
        asked,
        answer: Some(listing),
    }) = state.request.take()
    else {
        return;
    };
    let diddy: Vec<&'static str> = listing
        .iter()
        .filter(|(id, diddy)| *diddy && !state.joined.contains(id))
        .map(|(id, _)| *id)
        .collect();
    state.survey.answered(
        SPACE,
        &asked,
        |id| listing.iter().any(|(listed, _)| *listed == id),
        diddy.iter().map(|id| (*id).to_owned()).collect(),
        state.clock,
    );
    state.spoken_of = listing.iter().map(|(id, _)| *id).collect();
    state.spoken_at = state.clock;
    state.diddy_seen = diddy.iter().copied().collect();
    // One room a run: the next periodic check takes another one.
    state.recheck |= diddy.len() > 1;
    if let Some(&first) = diddy.first() {
        if join {
            state.joined.insert(first);
        } else {
            state.failed = true;
            state.recheck = true;
        }
    }
    state.runs -= 1;
    if state.schedule.finished() {
        run(state);
    }
}

fn joinable(state: &State) -> bool {
    state.request.as_ref().is_some_and(|request| {
        request.answer.as_ref().is_some_and(|listing| {
            listing
                .iter()
                .any(|(id, diddy)| *diddy && !state.joined.contains(id))
        })
    })
}

impl Model for Upkeep {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            clock: START,
            renamed: false,
            added: None,
            listed: false,
            off: false,
            synced: false,
            survey: SpaceSurvey::default(),
            schedule: RunSchedule::default(),
            waits: 0,
            runs: 0,
            request: None,
            joined: BTreeSet::new(),
            quit: false,
            failed: false,
            settled: false,
            aged: false,
            recheck: false,
            spoken_of: BTreeSet::new(),
            spoken_at: 0,
            diddy_seen: BTreeSet::new(),
            added_offline: false,
            quiet_start: false,
        };
        changed(&mut state);
        state
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        use Action::*;
        let mut actions = Vec::new();
        if state.added.is_none() {
            actions.push(Add);
        } else if !state.listed {
            actions.push(ServerLists);
        }
        if !state.renamed {
            actions.push(Rename);
        }
        // A new child is listed long before it counts as old.
        let caught_up = state.added.is_none() || state.listed;
        if state.off {
            actions.push(Launch);
            return actions;
        }
        if !state.quit {
            actions.push(Quit);
        }
        if state.added.is_some() && !state.synced {
            actions.push(Sync);
        }
        if state.waits > 0 {
            actions.push(Due);
        }
        match &state.request {
            Some(Request { answer: None, .. }) => actions.push(Serve),
            Some(_) => {
                actions.push(Arrive);
                if !state.failed && joinable(state) {
                    actions.push(JoinFails);
                }
            }
            None => {}
        }
        if state.recheck {
            actions.push(Recheck);
        }
        // No request takes an hour or a day.
        let idle = state.request.is_none();
        if state.added.is_some() && state.listed && !state.settled && idle {
            actions.push(Settle);
        }
        if state.renamed && !state.aged && caught_up && idle {
            actions.push(Age);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        use Action::*;
        matches!(
            action,
            ServerLists | Sync | Due | Serve | Arrive | Recheck | Launch | Age
        )
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match action {
            Action::Add => {
                state.added = Some(state.clock);
                state.added_offline |= state.off;
            }
            Action::Rename => state.renamed = true,
            Action::ServerLists => {
                state.listed = true;
                // Nothing tells the device: the periodic check comes after.
                state.recheck = true;
            }
            Action::Sync => {
                state.synced = true;
                changed(state);
            }
            Action::Due => {
                state.waits -= 1;
                if state.schedule.due() {
                    run(state);
                }
            }
            Action::Serve => {
                let mut listing = vec![(OLD, state.renamed)];
                if state.listed {
                    listing.push((NEW, true));
                }
                if let Some(request) = state.request.as_mut() {
                    request.answer = Some(listing);
                }
            }
            Action::Arrive => arrive(state, true),
            Action::JoinFails => arrive(state, false),
            Action::Recheck => {
                state.recheck = false;
                if state.schedule.start() {
                    run(state);
                }
            }
            Action::Quit => {
                state.quit = true;
                state.off = true;
                state.schedule = RunSchedule::default();
                state.waits = 0;
                state.runs = 0;
                state.request = None;
                state.recheck = false;
            }
            Action::Launch => {
                state.off = false;
                changed(state);
            }
            Action::Settle => {
                state.settled = true;
                state.clock += SETTLING_MS;
            }
            Action::Age => {
                state.aged = true;
                state.clock += MAX_AGE_MS;
                state.recheck = true;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "every options room of the space is joined",
                "◇□ (renamed ⇒ !old ∈ joined) ∧ (added ⇒ !new ∈ joined)",
                |_, s: &State| {
                    (!s.renamed || s.joined.contains(OLD))
                        && (s.added.is_none() || s.joined.contains(NEW))
                },
            ),
            Rule::always("one wait at a time", "□ waits ≤ 1", |_, s: &State| {
                s.waits <= 1
            }),
            Rule::always("one run at a time", "□ runs ≤ 1", |_, s: &State| {
                s.runs <= 1
            }),
            Rule::step(
                "the server is only asked when there may be news",
                "□ (a new request ⇒ a child it has not spoken of ∨ a Diddy room to join ∨ a day)",
                |_, before: &State, _, after: &State| {
                    let new = after.request.as_ref().filter(|request| {
                        request.answer.is_none()
                            && !before
                                .request
                                .as_ref()
                                .is_some_and(|old| old.answer.is_none())
                    });
                    new.is_none_or(|request| {
                        request
                            .asked
                            .iter()
                            .any(|child| !after.spoken_of.contains(child.id.as_str()))
                            || after.diddy_seen.iter().any(|id| !after.joined.contains(id))
                            || after.clock - after.spoken_at >= MAX_AGE_MS
                    })
                },
            ),
            Rule::possible(
                "an options room added while the app is off is joined",
                "∃◇ added offline ∧ !new ∈ joined",
                |_, s: &State| s.added_offline && s.joined.contains(NEW),
            ),
            Rule::possible(
                "a start with nothing new asks nothing",
                "∃◇ a run after a restart without a request",
                |_, s: &State| s.quiet_start,
            ),
        ]
    }
}

#[test]
fn options_rooms_are_found_without_asking_about_what_is_known() {
    check(&Upkeep);
}
