//! Picks can arrive before the first read or during any save.
use super::Writes;
use diddy_spec::{Model, Rule, check};

struct Saving;

#[derive(Clone, Debug, Default)]
struct State {
    writes: Writes,
    picks: u8,
    pending: Vec<u8>,
    saved: u8,
}

#[derive(Clone, Debug)]
enum Action {
    Load,
    Pick,
    Save(usize),
}

impl Model for Saving {
    type State = State;
    type Action = Action;
    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !s.writes.loaded {
            actions.push(Action::Load);
        }
        if s.picks < 3 {
            actions.push(Action::Pick);
        }
        actions.extend((0..s.pending.len()).map(Action::Save));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Pick)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Load => s.writes.loaded = true,
            Action::Pick => {
                s.picks += 1;
                s.writes.dirty = true;
            }
            Action::Save(index) => {
                s.saved = s.pending.remove(index);
                s.writes.writing = false;
            }
        }
        if s.writes.start() {
            s.pending.push(s.picks);
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only one history is written at a time",
                "□ |pending| ≤ 1",
                |_, s: &State| s.pending.len() <= 1,
            ),
            Rule::always(
                "the original history is read before saving",
                "□ (pending ≠ ∅ ⇒ loaded)",
                |_, s: &State| s.pending.is_empty() || s.writes.loaded,
            ),
            Rule::settled(
                "the last save includes every pick",
                "◇□ saved = picks",
                |_, s: &State| s.saved == s.picks,
            ),
        ]
    }
}

#[test]
fn picks_survive_the_initial_read_and_every_save() {
    check(&Saving);
}
