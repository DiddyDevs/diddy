//! Read receipts asked for while messages arrive, answered in any order.

use diddy_spec::{Model, Rule, check};

use super::*;

struct Receipts;

#[derive(Clone, Debug)]
struct State {
    reads: ReadRequests,
    /// The number of the newest message.
    latest: u8,
    /// Requests on their way, oldest first.
    waiting: Vec<(Ticket, u8)>,
    /// How the newest request ended, once it has.
    newest: Option<bool>,
    asked: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Arrive,
    /// The newest message is on screen.
    Look,
    Answer(usize, bool),
}

fn id(message: u8) -> String {
    format!("${message}")
}

impl Model for Receipts {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            reads: ReadRequests::default(),
            latest: 0,
            waiting: Vec::new(),
            newest: None,
            asked: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.latest < 2 {
            actions.push(Action::Arrive);
        }
        if s.asked < 3 && s.reads.target() != Some(id(s.latest).as_str()) {
            actions.push(Action::Look);
        }
        for request in 0..s.waiting.len() {
            actions.push(Action::Answer(request, true));
            actions.push(Action::Answer(request, false));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(..))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Arrive => s.latest += 1,
            Action::Look => {
                let ticket = s.reads.ask(Some(&id(s.latest)));
                s.waiting.push((ticket, s.latest));
                s.newest = None;
                s.asked += 1;
            }
            Action::Answer(request, success) => {
                let newest = request + 1 == s.waiting.len() && s.newest.is_none();
                let (ticket, _) = s.waiting.remove(request);
                if newest {
                    s.newest = Some(success);
                }
                if !success {
                    s.reads.failed(ticket);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "an older failure does not undo a newer read",
                "◇□ (newest succeeded ⇒ target ≠ none)",
                |_, s: &State| s.newest != Some(true) || s.reads.target().is_some(),
            ),
            Rule::settled(
                "the newest read that failed is asked for again",
                "◇□ (newest failed ⇒ target = none)",
                |_, s: &State| s.newest != Some(false) || s.reads.target().is_none(),
            ),
        ]
    }
}

#[test]
fn reading_while_requests_are_answered() {
    check(&Receipts);
}
