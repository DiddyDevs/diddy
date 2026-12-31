use diddy_spec::{Model, Rule, check};

use super::can_autofill;

struct Autofill;

#[derive(Clone, Debug, Default)]
struct State {
    versions: [u64; 3],
    edited: bool,
}

impl Model for Autofill {
    type State = State;
    type Action = usize;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<usize> {
        // Each field can be changed and then restored.
        (0..3).filter(|&i| s.versions[i] < 2).collect()
    }

    fn must_happen(&self, _: &usize) -> bool {
        false
    }

    fn apply(&self, s: &mut State, field: &usize) {
        s.versions[*field] += 1;
        s.edited = true;
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "only a pristine login accepts the last account",
            "□ (can_autofill ⇔ ¬edited)",
            |_, s: &State| can_autofill([0; 3], s.versions) != s.edited,
        )]
    }
}

#[test]
fn login_autofill() {
    check(&Autofill);
}
