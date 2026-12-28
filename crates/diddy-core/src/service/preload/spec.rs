//! The stores of a session are open once, and what was preloaded does not stay behind, in every
//! order in which the app preloads, restores, signs in and leaves the account.

use diddy_spec::{Model, Rule, check};

use super::Slot;

/// How often the user signs in to a new session.
const SIGN_INS: u8 = 2;

struct Start;

/// What has the stores of `session` open, or opens them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Opened {
    session: u8,
    ready: bool,
}

/// Holds the session lock while it runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Command {
    Restore,
    SignIn,
    /// The session stops, for another account or for good.
    Leave,
}

#[derive(Clone, Debug)]
struct State {
    slot: Slot<()>,
    /// The session file.
    stored: u8,
    preloads: Vec<Opened>,
    /// And whether it has taken a preload.
    command: Option<(Command, bool)>,
    /// The session the client is for, which has its stores open.
    client: Option<u8>,
    preload_used: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Preload,
    PreloadReady,
    Begin(Command),
    /// The command goes on, once what it has taken is ready.
    Finish,
}

impl Model for Start {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            slot: Slot::default(),
            stored: 0,
            preloads: Vec::new(),
            command: None,
            client: None,
            preload_used: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let opening = s.preloads.iter().any(|preload| !preload.ready);
        let idle = s.command.is_none();
        [
            // More would only be more of the same.
            (s.preloads.len() < 2).then_some(Action::Preload),
            opening.then_some(Action::PreloadReady),
            (idle && s.client.is_none()).then_some(Action::Begin(Command::Restore)),
            (idle && s.client.is_none() && s.stored < SIGN_INS)
                .then_some(Action::Begin(Command::SignIn)),
            (idle && s.client.is_some()).then_some(Action::Begin(Command::Leave)),
            s.command
                .is_some_and(|(_, took)| !(took && opening))
                .then_some(Action::Finish),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::PreloadReady | Action::Finish)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Preload => {
                let mut started = false;
                s.slot.start(|| started = true);
                if started {
                    s.preloads.push(Opened {
                        session: s.stored,
                        ready: false,
                    });
                }
            }
            Action::PreloadReady => s
                .preloads
                .iter_mut()
                .for_each(|preload| preload.ready = true),
            Action::Begin(command) => s.command = Some((*command, s.slot.take().is_some())),
            Action::Finish => {
                let Some((command, took)) = s.command.take() else {
                    return;
                };
                // The client of a restore goes on with the stores, everyone else closes them.
                let preloaded = took.then(|| s.preloads.pop()).flatten();
                match command {
                    Command::Restore => {
                        s.preload_used |= preloaded.is_some();
                        s.client = Some(preloaded.map_or(s.stored, |preload| preload.session));
                    }
                    Command::SignIn => {
                        s.stored += 1;
                        s.client = Some(s.stored);
                    }
                    Command::Leave => s.client = None,
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the stores of a session are open once",
                "□ ¬(client = s ∧ preloaded = s)",
                |_, s: &State| {
                    let open = |preload: &Opened| s.client == Some(preload.session);
                    !s.preloads.iter().any(open)
                },
            ),
            Rule::always(
                "the client is for the stored session",
                "□ (client ⇒ client = stored)",
                |_, s: &State| s.client.is_none_or(|client| client == s.stored),
            ),
            Rule::settled(
                "nothing preloaded stays behind",
                "◇□ (client ⇒ preloaded = ∅)",
                |_, s: &State| s.client.is_none() || s.preloads.is_empty(),
            ),
            Rule::possible(
                "a restore goes on with what was preloaded",
                "∃◇ used",
                |_, s: &State| s.preload_used,
            ),
        ]
    }
}

#[test]
fn the_stores_are_open_once_in_every_order() {
    check(&Start);
}
