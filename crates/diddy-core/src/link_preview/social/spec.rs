//! Replay settings changes between queuing, obtaining a network turn and
//! receiving a response. Reconstruct the owners for each path so cloning a
//! model state never keeps a revoked weak reference alive.
use super::{Consent, Embeds};
use diddy_spec::{Model, Rule, check};
use std::sync::Arc;
const URL: &str = "https://x.com/a/status/42";
struct Preview;
#[derive(Clone, Debug)]
enum Action {
    ToggleX,
    ToggleWeb,
    Queue,
    Send,
    Receive,
}
#[derive(Clone, Debug, Default)]
struct State {
    enabled: bool,
    web: bool,
    queued: Option<Embeds>,
    revoked: bool,
    stage: u8,
    allowed: bool,
}
impl Model for Preview {
    type State = State;
    type Action = Action;
    fn start(&self) -> State {
        State::default()
    }
    fn actions(&self, s: &State) -> Vec<Action> {
        let mut a = vec![Action::ToggleX, Action::ToggleWeb];
        match s.stage {
            0 => a.push(Action::Queue),
            1 => a.push(Action::Send),
            2 => a.push(Action::Receive),
            _ => {}
        }
        a
    }
    fn must_happen(&self, a: &Action) -> bool {
        matches!(a, Action::Send | Action::Receive)
    }
    fn apply(&self, s: &mut State, a: &Action) {
        s.allowed = false;
        match a {
            Action::ToggleX => s.enabled = !s.enabled,
            Action::ToggleWeb => s.web = !s.web,
            Action::Queue => {
                s.queued = Some(Embeds {
                    x: s.enabled,
                    web: s.web,
                    ..Default::default()
                });
                s.stage = 1;
            }
            Action::Send | Action::Receive => {
                let owner = Arc::new(());
                let ticket = Consent::new(s.queued.unwrap(), &owner);
                if s.revoked {
                    drop(owner);
                }
                s.allowed = ticket.permits(URL);
                s.stage += 1;
            }
        }
        if s.queued.is_some() && matches!(a, Action::ToggleX | Action::ToggleWeb) {
            s.revoked = true;
        }
    }
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::<Self>::always(
                "a revoked preview never sends or publishes",
                "□ (revoked ⇒ ¬allowed)",
                |_, s| !s.revoked || !s.allowed,
            ),
            Rule::<Self>::always(
                "web consent cannot enable X",
                "□ (allowed ⇒ X)",
                |_, s| !s.allowed || s.enabled,
            ),
            Rule::<Self>::possible(
                "selected posts can arrive",
                "◇ (received ∧ allowed)",
                |_, s| s.stage == 3 && s.allowed,
            ),
        ]
    }
}
#[test]
fn preview_consent_in_every_order() {
    check(&Preview);
}
