//! An open room shows the pins the server has, in every order in which
//! others and we change them, the sync and the answers arrive, and the room is
//! left and opened again.

use diddy_spec::{Model, Rule, check};

use super::*;

/// How often others change the pins, and we do.
const THEIRS: u8 = 2;
const OURS: u8 = 2;

struct Room;

#[derive(Clone, Debug)]
struct State {
    /// On the server: whether our message is pinned, and theirs.
    server: (bool, bool),
    /// The server's pins changed since the sync was sent last.
    unsynced: bool,
    /// Sync responses on their way, the oldest first.
    syncs: Vec<(bool, bool)>,
    /// What the room's local state says.
    local: Option<(bool, bool)>,
    open: bool,
    pins: Pins,
    /// Our requests: one after the other, as they wait for each other.
    ours: Option<Request>,
    /// The first look at the server, when the local state knows nothing.
    look: Option<Request>,
    changed: (u8, u8),
    reopened: bool,
}

#[derive(Clone, Copy, Debug)]
struct Request {
    asked: u32,
    /// What the server said; `None` while the request is on its way there.
    answer: Option<(bool, bool)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    /// Someone else pins their message, or unpins it.
    Theirs,
    /// We do so with ours.
    Ours,
    OursAtServer,
    OursAnswered,
    LookAtServer,
    LookAnswered,
    SyncSent,
    SyncArrives,
    Leave,
    Open,
}

fn ids((ours, theirs): (bool, bool)) -> Vec<String> {
    let ours = ours.then(|| "$ours".to_owned());
    ours.into_iter()
        .chain(theirs.then(|| "$theirs".to_owned()))
        .collect()
}

impl State {
    /// As `Core::forward_pins` starts.
    fn open(&mut self) {
        self.open = true;
        if !self.pins.opened(self.local.map(ids)) {
            self.look = Some(Request {
                asked: self.pins.asked(),
                answer: None,
            });
        }
    }
}

impl Model for Room {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            server: (false, false),
            unsynced: true,
            syncs: Vec::new(),
            local: None,
            open: false,
            pins: Pins::default(),
            ours: None,
            look: None,
            changed: (0, 0),
            reopened: false,
        };
        state.open();
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let step = |request: &Option<Request>, server, answered| {
            let request = request.as_ref()?;
            Some(if request.answer.is_none() {
                server
            } else {
                answered
            })
        };
        [
            (s.changed.1 < THEIRS).then_some(Action::Theirs),
            (s.open && s.changed.0 < OURS && s.ours.is_none()).then_some(Action::Ours),
            step(&s.ours, Action::OursAtServer, Action::OursAnswered),
            step(&s.look, Action::LookAtServer, Action::LookAnswered),
            s.unsynced.then_some(Action::SyncSent),
            (!s.syncs.is_empty()).then_some(Action::SyncArrives),
            (s.open && !s.reopened).then_some(Action::Leave),
            (!s.open).then_some(Action::Open),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Theirs | Action::Ours | Action::Leave)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Theirs => {
                s.changed.1 += 1;
                s.server.1 = !s.server.1;
                s.unsynced = true;
            }
            Action::Ours => {
                s.changed.0 += 1;
                s.ours = Some(Request {
                    asked: s.pins.asked(),
                    answer: None,
                });
            }
            Action::OursAtServer => {
                s.server.0 = !s.server.0;
                s.unsynced = true;
                s.ours.as_mut().unwrap().answer = Some(s.server);
            }
            Action::OursAnswered => {
                let request = s.ours.take().unwrap();
                s.pins.answered(request.asked, ids(request.answer.unwrap()));
            }
            Action::LookAtServer => s.look.as_mut().unwrap().answer = Some(s.server),
            Action::LookAnswered => {
                let request = s.look.take().unwrap();
                s.pins.answered(request.asked, ids(request.answer.unwrap()));
            }
            Action::SyncSent => {
                // Only the newest state, however often it changed.
                s.unsynced = false;
                s.syncs.push(s.server);
            }
            Action::SyncArrives => {
                let pins = s.syncs.remove(0);
                s.local = Some(pins);
                if s.open {
                    s.pins.synced(Some(ids(pins)));
                }
            }
            Action::Leave => {
                s.open = false;
                s.reopened = true;
                // Ends with the task that waits for it.
                s.look = None;
            }
            Action::Open => s.open(),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the room shows the pins the server has",
                "◇□ (shown = server)",
                |_, s: &State| s.pins.shown() == Some(&*ids(s.server)),
            ),
            Rule::step(
                "our own change shows with its answer",
                "□ (answered ∧ no newer sync ⇒ shown′ = answer)",
                |_, before: &State, action, after: &State| {
                    let request = before.ours.filter(|_| *action == Action::OursAnswered);
                    request.is_none_or(|request| {
                        before.pins.asked() != request.asked
                            || after.pins.shown() == request.answer.map(ids).as_deref()
                    })
                },
            ),
            Rule::possible(
                "an answer comes after the sync that knows more",
                "∃◇ (answered ∧ synced > asked)",
                |_, s: &State| {
                    s.ours.is_some_and(|request| {
                        request
                            .answer
                            .is_some_and(|answer| s.local.is_some_and(|local| local != answer))
                            && s.pins.asked() > request.asked + 1
                    })
                },
            ),
        ]
    }
}

#[test]
fn the_pins_follow_the_server_in_every_order() {
    check(&Room);
}
