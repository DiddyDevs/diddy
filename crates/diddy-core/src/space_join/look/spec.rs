//! Auto-join of one space, in every order in which the admin's changes, sync,
//! the server's answers, the switch, a restart and time can come. The steps
//! call [`Look`], [`unseen`], [`seen_after`] and [`unsure`]; reading the store,
//! asking and joining are as `auto_join_space` does them.
//!
//! The space has a room from the start and a sub-space by invite only, whose
//! rooms its members' servers list all the same. An admin adds one room to the
//! space and one to the sub-space. The user may be let into the sub-space, and
//! may leave the first room. Joining a room may fail once.

use std::collections::BTreeSet;

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::space_join::{Standing, joinable, seen_after, unseen, unsure};

const OLD: &str = "!old";
const SUB: &str = "!sub";
/// Added to the space.
const NEAR: &str = "!near";
/// Added to the sub-space.
const DEEP: &str = "!deep";
const START: u64 = 10 * SURE_MS;

struct AutoJoin;

/// A run between its look at the store and the answer it acts on.
#[derive(Clone, Debug)]
struct Request {
    children: Vec<Child>,
    /// What the server listed, once it has answered.
    answer: Option<Vec<&'static str>>,
}

#[derive(Clone, Debug)]
struct State {
    clock: u64,
    // The server.
    /// When it was added.
    near: Option<u64>,
    near_listed: bool,
    deep: bool,
    // The device.
    off: bool,
    near_synced: bool,
    sub_synced: bool,
    /// What the settings hold, and what a quit before they were saved loses.
    seen: Vec<String>,
    look: Option<Look>,
    request: Option<Request>,
    /// An event came, or the check that runs every ten minutes is due.
    due: bool,
    joined: BTreeSet<&'static str>,
    // What may still happen.
    quit: bool,
    failed: bool,
    left: bool,
    switched: bool,
    hours: u8,
    // What the spec remembers by itself, to judge the requests.
    spoken_of: BTreeSet<&'static str>,
    spoken_at: Option<u64>,
    failed_last: bool,
    /// The list auto-join worked with is not the one it left.
    seen_lost: bool,
    pulled_back: bool,
    /// Looks after a restart that asked nothing.
    quiet_start: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Action {
    AddNear,
    AddDeep,
    ServerLists,
    SyncNear,
    LetIntoSub,
    SyncSub,
    /// A look at the store, which asks the server or not.
    Look,
    Serve,
    Arrive,
    JoinFails,
    LeaveOld,
    /// Off and on again.
    Switch,
    Hour,
    Quit,
    QuitUnsaved,
    Launch,
}

fn child(id: &str, sent: u64) -> Child {
    Child {
        id: id.into(),
        sent,
    }
}

/// The rooms the store has below the space.
fn children(state: &State) -> Vec<Child> {
    let mut children = vec![child(OLD, 0), child(SUB, 0)];
    if let Some(added) = state.near.filter(|_| state.near_synced) {
        children.push(child(NEAR, added));
    }
    if state.sub_synced && state.deep {
        children.push(child(DEEP, START));
    }
    children
}

fn must_ask(state: &State) -> bool {
    !state.off
        && state.request.is_none()
        && state
            .look
            .as_ref()
            .is_none_or(|look| !look.holds(&children(state), &state.seen, state.clock))
}

fn listed_room(id: &str) -> HierarchyRoom {
    HierarchyRoom {
        room_id: id.into(),
        is_space: id == SUB,
        open: id != SUB,
        via: Vec::new(),
    }
}

fn standing<'a>(state: &'a State) -> impl Fn(&str) -> Standing + 'a {
    |id| {
        if state.joined.contains(id) {
            Standing::Joined
        } else {
            Standing::Outside
        }
    }
}

fn to_join(state: &State, listed: &[&str]) -> Vec<String> {
    let rooms: Vec<HierarchyRoom> = listed.iter().map(|id| listed_room(id)).collect();
    let fresh: Vec<HierarchyRoom> = unseen(&rooms, &state.seen).into_iter().cloned().collect();
    joinable(&fresh, standing(state))
        .into_iter()
        .map(|room| room.room_id.clone())
        .collect()
}

fn arrive(state: &mut State, fails: bool) {
    let Some(Request {
        children,
        answer: Some(listed),
    }) = state.request.take()
    else {
        return;
    };
    let joining = to_join(state, &listed);
    let mut failed = Vec::new();
    if fails {
        state.failed = true;
        failed.extend(joining.first().cloned());
    }
    for id in [OLD, NEAR, DEEP] {
        if joining.iter().any(|join| join == id) && !failed.iter().any(|fail| fail == id) {
            state.joined.insert(id);
            state.pulled_back |= id == OLD && state.left && !state.switched;
        }
    }
    let rooms: Vec<HierarchyRoom> = listed.iter().map(|id| listed_room(id)).collect();
    let next = seen_after(&rooms, &failed);
    let unsure = unsure(&rooms, &failed, standing(state));
    state.look = Some(Look::new(&rooms, &children, unsure, &next, state.clock));
    state.seen = next;
    state.spoken_of = listed.into_iter().collect();
    state.spoken_at = Some(state.clock);
    state.failed_last = !failed.is_empty();
    state.seen_lost = false;
}

impl Model for AutoJoin {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            clock: START,
            near: None,
            near_listed: false,
            deep: false,
            off: false,
            near_synced: false,
            sub_synced: false,
            seen: Vec::new(),
            look: None,
            request: None,
            due: true,
            joined: BTreeSet::new(),
            quit: false,
            failed: false,
            left: false,
            switched: false,
            hours: 0,
            spoken_of: BTreeSet::new(),
            spoken_at: None,
            failed_last: false,
            seen_lost: false,
            pulled_back: false,
            quiet_start: false,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        use Action::*;
        let mut actions = Vec::new();
        if state.near.is_none() {
            actions.push(AddNear);
        } else if !state.near_listed {
            actions.push(ServerLists);
        }
        if !state.deep {
            actions.push(AddDeep);
        }
        if state.off {
            actions.push(Launch);
            return actions;
        }
        if !state.quit {
            actions.push(Quit);
            if state.look.is_some() {
                actions.push(QuitUnsaved);
            }
        }
        if state.near.is_some() && !state.near_synced {
            actions.push(SyncNear);
        }
        if !state.joined.contains(SUB) {
            actions.push(LetIntoSub);
        } else if !state.sub_synced {
            actions.push(SyncSub);
        }
        match &state.request {
            Some(Request { answer: None, .. }) => actions.push(Serve),
            Some(Request {
                answer: Some(listed),
                ..
            }) => {
                actions.push(Arrive);
                if !state.failed && !to_join(state, listed).is_empty() {
                    actions.push(JoinFails);
                }
            }
            None => {}
        }
        if state.due && state.request.is_none() {
            actions.push(Look);
        }
        if !state.left && state.joined.contains(OLD) {
            actions.push(LeaveOld);
        }
        if !state.switched {
            actions.push(Switch);
        }
        // The server lists a room long before an hour is over, and no request
        // takes that long. Two hours: far from the day after which every look
        // ends, which would hide what the others miss.
        if state.hours < 2 && state.request.is_none() && (state.near_listed || state.near.is_none())
        {
            actions.push(Hour);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        use Action::*;
        matches!(
            action,
            ServerLists | SyncNear | SyncSub | Look | Serve | Arrive | Hour | Launch
        )
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match action {
            Action::AddNear => state.near = Some(state.clock),
            Action::AddDeep => {
                state.deep = true;
                state.sub_synced = false;
            }
            Action::ServerLists => {
                state.near_listed = true;
                // Nothing tells the device: the next check comes after.
                state.due = true;
            }
            Action::SyncNear => {
                state.near_synced = true;
                state.due = true;
            }
            Action::LetIntoSub => {
                state.joined.insert(SUB);
            }
            Action::SyncSub => {
                state.sub_synced = true;
                state.due = true;
            }
            Action::Look => {
                state.due = false;
                if must_ask(state) {
                    state.request = Some(Request {
                        children: children(state),
                        answer: None,
                    });
                }
            }
            Action::Serve => {
                let mut listed = vec![OLD, SUB];
                if state.near_listed {
                    listed.push(NEAR);
                }
                if state.deep {
                    listed.push(DEEP);
                }
                if let Some(request) = state.request.as_mut() {
                    request.answer = Some(listed);
                }
            }
            Action::Arrive => arrive(state, false),
            Action::JoinFails => arrive(state, true),
            Action::LeaveOld => {
                state.left = true;
                state.joined.remove(OLD);
            }
            Action::Switch => {
                state.switched = true;
                state.request = None;
                state.seen = Vec::new();
                state.seen_lost = true;
                state.due = true;
            }
            Action::Hour => {
                state.hours += 1;
                state.clock += UNSURE_MS;
                state.due = true;
            }
            Action::Quit | Action::QuitUnsaved => {
                state.quit = true;
                state.off = true;
                state.request = None;
                if *action == Action::QuitUnsaved {
                    state.seen = Vec::new();
                    state.seen_lost = true;
                    // It is as if it had been switched off and on.
                    state.switched = true;
                }
            }
            Action::Launch => {
                state.off = false;
                state.due = true;
                state.quiet_start |= !must_ask(state);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "every room added is joined, however deep",
                "◇□ (near ⇒ !near ∈ joined) ∧ (deep ⇒ !deep ∈ joined)",
                |_, s: &State| {
                    // A look made at the very end is good for another hour.
                    let late = s.spoken_at == Some(s.clock) && !s.spoken_of.contains(DEEP);
                    (s.near.is_none() || s.joined.contains(NEAR) || s.failed_last)
                        && (!s.deep || s.joined.contains(DEEP) || s.failed_last || late)
                },
            ),
            Rule::always(
                "a room the user left stays left",
                "□ ¬ (left ∧ !old joined again without the switch)",
                |_, s: &State| !s.pulled_back,
            ),
            Rule::step(
                "the server is only asked when there may be news",
                "□ (a new request ⇒ the first ∨ a room it has not spoken of ∨ a list that was lost \
                 ∨ an hour while a sub-space is closed to the user or a join failed)",
                |_, before: &State, action: &Action, after: &State| {
                    let Some(spoken_at) = before.spoken_at else {
                        return true;
                    };
                    let hour = after.clock - spoken_at >= UNSURE_MS;
                    *action != Action::Look
                        || after.request.is_none()
                        || children(after)
                            .iter()
                            .any(|child| !after.spoken_of.contains(child.id.as_str()))
                        || after.seen_lost
                        || (hour && (after.failed_last || !after.joined.contains(SUB)))
                        // Let in since: the look does not know yet.
                        || (hour && after.look.as_ref().is_some_and(|look| look.unsure))
                },
            ),
            Rule::possible(
                "a start with nothing new asks nothing",
                "∃◇ a restart without a request",
                |_, s: &State| s.quiet_start,
            ),
            Rule::possible(
                "a room in a sub-space the user is not in is joined",
                "∃◇ !deep ∈ joined ∧ !sub ∉ joined",
                |_, s: &State| s.joined.contains(DEEP) && !s.joined.contains(SUB),
            ),
        ]
    }
}

#[test]
fn rooms_are_joined_without_asking_about_what_is_known() {
    check(&AutoJoin);
}
