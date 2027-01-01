//! Waiting for a room or space, in every order in which the user asks, goes elsewhere and signs
//! out while the server answers and the lists catch up.

use std::collections::BTreeSet;

use diddy_spec::{Model, Rule, check};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Target {
    id: &'static str,
    space: bool,
    /// Whether the rail moves to it: not for a direct chat that was just started.
    reveal: bool,
}

const TARGETS: [Target; 3] = [
    Target {
        id: "!joined",
        space: false,
        reveal: true,
    },
    Target {
        id: "!space",
        space: true,
        reveal: true,
    },
    Target {
        id: "!dm",
        space: false,
        reveal: false,
    },
];

const ASKS: u8 = 2;
const MOVES: u8 = 2;

struct Waiting;

#[derive(Clone, Debug)]
struct State {
    waiting: WaitingRoom,
    /// The requests the server has not answered, with the number of each.
    in_flight: Vec<(u8, Target, Ticket)>,
    promotions: Vec<(u8, Ticket)>,
    /// Joined, but the lists do not have it yet.
    coming: BTreeSet<Target>,
    listed: BTreeSet<Target>,
    /// The request the user still expects to be taken to.
    expected: Option<(u8, Target)>,
    asked: u8,
    moves: u8,
    signed_out: bool,
    opened: bool,
    /// Something was opened that was not expected, or before it was listed.
    astray: bool,
    /// The message of the last notification clicked.
    clicked: Option<String>,
    /// A click led to another message than its own.
    wrong_message: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Ask(Target),
    Notification(Target),
    BackgroundClick,
    Prepared(u8, bool),
    /// The user picks a listed room or space, or a page (`None`).
    Choose(Option<Target>),
    Answer {
        number: u8,
        ok: bool,
    },
    Arrive(Target),
    SignOut,
}

/// What the client does when it shows the room or space: a move like the user's own.
fn open(s: &mut State, id: &str) {
    s.astray |= !s
        .expected
        .is_some_and(|(_, target)| target.id == id && s.listed.contains(&target));
    s.expected = None;
    s.opened = true;
    s.waiting.left();
}

/// A notification about the room `id` is clicked, each with a message of its own.
fn click(s: &mut State, id: &str) {
    let event = Some(format!("${}", s.asked));
    s.clicked.clone_from(&event);
    s.waiting.notify_room(id.to_owned(), event);
}

/// The room list and the space list changed: whatever is waited for may be there.
fn look(s: &mut State) {
    let listed = |spaces: bool| {
        let listed = &s.listed;
        move |id: &str| listed.iter().any(|t| t.id == id && t.space == spaces)
    };
    if let Some((notice, ())) = s
        .waiting
        .take_notification(|id| listed(false)(id).then_some(()))
    {
        s.wrong_message |= notice.event != s.clicked;
        open(s, &notice.room);
    } else if let Some(space) = s.waiting.take_space(listed(true)) {
        open(s, &space);
    } else if let Some(wanted) = s.waiting.take_room(listed(false)) {
        open(s, &wanted.id);
    }
}

impl Model for Waiting {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            waiting: WaitingRoom::default(),
            in_flight: Vec::new(),
            promotions: Vec::new(),
            coming: BTreeSet::new(),
            listed: BTreeSet::new(),
            expected: None,
            asked: 0,
            moves: 0,
            signed_out: false,
            opened: false,
            astray: false,
            clicked: None,
            wrong_message: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !s.signed_out {
            actions.push(Action::SignOut);
            if s.asked < ASKS {
                actions.push(Action::BackgroundClick);
                actions.extend(TARGETS.map(Action::Ask));
                actions.extend(
                    TARGETS
                        .into_iter()
                        .filter(|t| !t.space)
                        .map(Action::Notification),
                );
            }
            if s.moves < MOVES {
                actions.push(Action::Choose(None));
                actions.extend(s.listed.iter().map(|&t| Action::Choose(Some(t))));
            }
        }
        for &(number, _) in &s.promotions {
            actions.extend([true, false].map(|ok| Action::Prepared(number, ok)));
        }
        for &(number, ..) in &s.in_flight {
            actions.extend([true, false].map(|ok| Action::Answer { number, ok }));
        }
        // The list may have it before the request is answered.
        let under_way = s.in_flight.iter().map(|&(_, target, _)| target);
        let arriving: BTreeSet<Target> = under_way
            .chain(s.coming.iter().copied())
            .filter(|target| !s.listed.contains(target))
            .collect();
        actions.extend(arriving.into_iter().map(Action::Arrive));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Answer { .. } | Action::Arrive(_) | Action::Prepared(..)
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::BackgroundClick => {
                s.asked += 1;
                s.expected = Some((s.asked, TARGETS[2]));
                s.promotions.push((s.asked, s.waiting.ask()));
            }
            Action::Prepared(number, available) => {
                let at = s.promotions.iter().position(|&(n, _)| n == number).unwrap();
                let (_, ticket) = s.promotions.remove(at);
                let current = s.expected.is_some_and(|(n, _)| n == number);
                if s.waiting.can_promote(ticket, available) {
                    s.astray |= !current || !available;
                    let target = TARGETS[2];
                    click(s, target.id);
                    if !s.listed.contains(&target) {
                        s.coming.insert(target);
                    }
                    look(s);
                } else if current && !available {
                    s.expected = None;
                }
            }
            Action::Notification(target) => {
                s.asked += 1;
                s.expected = Some((s.asked, target));
                click(s, target.id);
                if !s.listed.contains(&target) {
                    s.coming.insert(target);
                }
                look(s);
            }
            Action::Ask(target) => {
                s.asked += 1;
                let ticket = s.waiting.ask();
                s.in_flight.push((s.asked, target, ticket));
                s.expected = Some((s.asked, target));
            }
            Action::Choose(choice) => {
                s.moves += 1;
                s.expected = None;
                // A listed one goes through `want`, as from the quick switcher, the one waited
                // for included. Showing anything is a move.
                if let Some(target) = choice {
                    s.waiting.want(target.id, target.reveal, true);
                }
                s.waiting.left();
            }
            Action::Answer { number, ok } => {
                let at = s.in_flight.iter().position(|&(n, ..)| n == number);
                let (_, target, ticket) = s.in_flight.remove(at.expect("in flight"));
                if !ok {
                    if s.expected.is_some_and(|(n, _)| n == number) {
                        s.expected = None;
                    }
                    return;
                }
                if !s.listed.contains(&target) {
                    s.coming.insert(target);
                }
                let listed = s.listed.contains(&target);
                if s.waiting.is_current(ticket) && s.waiting.want(target.id, target.reveal, listed)
                {
                    open(s, target.id);
                }
            }
            Action::Arrive(target) => {
                s.coming.remove(&target);
                s.listed.insert(target);
                look(s);
            }
            Action::SignOut => {
                s.signed_out = true;
                s.expected = None;
                s.listed.clear();
                s.waiting.left();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a room or space is only opened while the user still waits for it",
                "□ ¬astray",
                |_, s: &State| !s.astray,
            ),
            Rule::always(
                "a click leads to its own message",
                "□ (take = (room, event) ⇒ event = event of the last click)",
                |_, s: &State| !s.wrong_message,
            ),
            Rule::settled(
                "what was asked for last is opened once it is there",
                "◇□ (expected = ∅)",
                |_, s: &State| s.expected.is_none(),
            ),
            Rule::possible(
                "a room or space is opened",
                "∃◇ opened",
                |_, s: &State| s.opened,
            ),
        ]
    }
}

#[test]
fn a_wait_takes_you_there_only_while_you_wait() {
    check(&Waiting);
}
