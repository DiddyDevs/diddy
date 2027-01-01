//! Joining from Explore, in every order in which the server answers, the room
//! list catches up, and one asks, leaves and comes back.

use std::collections::BTreeSet;

use diddy_spec::{Model, Rule, check};

use super::*;

const KEYS: [&str; 2] = ["#a:x", "#b:x"];

struct Joining;

#[derive(Clone, Debug)]
struct State {
    joins: Joins,
    on_explore: bool,
    visit: u64,
    in_flight: BTreeSet<&'static str>,
    /// Joined, but the room list does not have it yet.
    coming: BTreeSet<&'static str>,
    listed: BTreeSet<&'static str>,
    /// The join the user still expects to be taken to.
    expected: Option<&'static str>,
    latest: Option<&'static str>,
    wrong_prompt: bool,
    asked: u8,
    opened: bool,
    /// A room was shown that was not expected there, or before it was listed.
    astray: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Ask { key: &'static str, open: bool },
    Leave,
    Return,
    RevisitBeforeObserver,
    Answer { key: &'static str, ok: bool },
    Arrive(&'static str),
}

/// The view looks whether the room it waits for is there.
fn look(s: &mut State) {
    let listed = &s.listed;
    let Some(room) = s.joins.take_ready(|id| listed.contains(id)) else {
        return;
    };
    s.astray |=
        !s.on_explore || s.expected != Some(room.as_str()) || !s.listed.contains(room.as_str());
    s.expected = None;
    s.opened = true;
    // Showing the room leaves Explore.
    s.on_explore = false;
    s.latest = None;
    s.joins.left();
}

impl Model for Joining {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            joins: Joins::default(),
            on_explore: true,
            visit: 0,
            in_flight: BTreeSet::new(),
            coming: BTreeSet::new(),
            listed: BTreeSet::new(),
            expected: None,
            latest: None,
            wrong_prompt: false,
            asked: 0,
            opened: false,
            astray: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.on_explore {
            actions.push(Action::Leave);
            if s.visit == 0 && s.latest.is_some() && s.expected.is_none() {
                actions.push(Action::RevisitBeforeObserver);
            }
            if s.asked < 3 {
                for key in KEYS {
                    actions.extend([true, false].map(|open| Action::Ask { key, open }));
                }
            }
        } else {
            actions.push(Action::Return);
        }
        for &key in &s.in_flight {
            actions.extend([true, false].map(|ok| Action::Answer { key, ok }));
        }
        actions.extend(s.coming.iter().map(|&room| Action::Arrive(room)));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer { .. } | Action::Arrive(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Ask { key, open } => {
                s.asked += 1;
                if s.joins.ask(key, open, s.visit) {
                    s.in_flight.insert(key);
                    s.latest = Some(key);
                }
                if open {
                    s.expected = Some(key);
                }
                look(s);
            }
            Action::Leave => {
                s.on_explore = false;
                s.expected = None;
                s.latest = None;
                s.joins.left();
            }
            Action::Return => s.on_explore = true,
            Action::RevisitBeforeObserver => {
                s.visit += 1;
                s.latest = None;
            }
            Action::Answer { key, ok } => {
                s.in_flight.remove(key);
                // The room's ID stands for its key here.
                let prompt = s.joins.answered(key, ok.then(|| key.to_owned()), s.visit);
                s.wrong_prompt |= prompt != (!ok && s.on_explore && s.latest == Some(key));
                if s.latest == Some(key) {
                    s.latest = None;
                }
                if !ok && s.expected == Some(key) {
                    s.expected = None;
                } else if ok && !s.listed.contains(key) {
                    s.coming.insert(key);
                }
                look(s);
            }
            Action::Arrive(room) => {
                s.coming.remove(room);
                s.listed.insert(room);
                look(s);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only a current refusal prompts",
                "□ ¬wrong_prompt",
                |_, s: &State| !s.wrong_prompt,
            ),
            Rule::always(
                "a joined room is only shown where it was asked for",
                "□ ¬astray",
                |_, s: &State| !s.astray,
            ),
            Rule::settled(
                "the room asked for is shown once it is there",
                "◇□ (expected = ∅)",
                |_, s: &State| s.expected.is_none(),
            ),
            Rule::possible("a room is shown", "∃◇ opened", |_, s: &State| s.opened),
        ]
    }
}

#[test]
fn a_join_takes_you_there_only_while_you_wait() {
    check(&Joining);
}
