//! Editing the next keyword and receiving the previous save's reply can happen in either order.
use super::should_clear_keyword;
use diddy_spec::{Model, Rule, check};

struct Keyword;

#[derive(Clone, Debug)]
struct State {
    field: &'static str,
    edited: bool,
    saved: Option<bool>,
}

#[derive(Clone, Debug)]
enum Action {
    Edit,
    Reply(bool),
}

impl Model for Keyword {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            field: "News",
            edited: false,
            saved: None,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !state.edited {
            actions.push(Action::Edit);
        }
        if state.saved.is_none() {
            actions.extend([Action::Reply(true), Action::Reply(false)]);
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Edit => {
                state.field = "Sports";
                state.edited = true;
            }
            Action::Reply(saved) => {
                state.saved = Some(saved);
                if should_clear_keyword("News", state.field, saved) {
                    state.field = "";
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::always(
            "a keyword reply preserves the next draft",
            "□ (field = if edited then Sports else if saved then empty else News)",
            |_, state: &State| {
                state.field
                    == match (state.edited, state.saved) {
                        (true, _) => "Sports",
                        (false, Some(true)) => "",
                        (false, _) => "News",
                    }
            },
        )]
    }
}

#[test]
fn keyword_edits_and_replies_can_arrive_in_either_order() {
    check(&Keyword);
}
