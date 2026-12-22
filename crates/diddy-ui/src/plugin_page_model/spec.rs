//! A view can arrive before or after a tab click, including a click on a stale tab.
//! Three plugins let us distinguish the previous tab from any other survivor.
use diddy_spec::{Model, Rule, check};

use super::Panels;

struct Tabs;

#[derive(Clone, Debug)]
enum Action {
    OpenOrUpdate(&'static str),
    CloseOrRemove(&'static str),
    Select(&'static str),
}

impl Model for Tabs {
    type State = Panels;
    type Action = Action;

    fn start(&self) -> Panels {
        Panels::default()
    }

    fn actions(&self, _: &Panels) -> Vec<Action> {
        ["a", "b", "c"]
            .into_iter()
            .flat_map(|id| {
                [
                    Action::OpenOrUpdate(id),
                    Action::CloseOrRemove(id),
                    Action::Select(id),
                ]
            })
            .collect()
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, panels: &mut Panels, action: &Action) {
        match action {
            Action::OpenOrUpdate(id) => panels.update(id, true),
            Action::CloseOrRemove(id) => panels.update(id, false),
            Action::Select(id) => panels.select(id),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::<Self>::step(
                "only a new panel comes forward on update",
                "□ (view(i) ⇒ (i ∈ open ⇒ order′ = order) ∧ (i ∉ open ⇒ front′ = i))",
                |_, before: &Panels, action, after| match action {
                    Action::OpenOrUpdate(id) if before.0.iter().any(|p| p == id) => before == after,
                    Action::OpenOrUpdate(id) => after.front() == Some(*id),
                    _ => true,
                },
            ),
            Rule::<Self>::step(
                "a click brings an open tab forward and ignores a closed one",
                "□ (click(i) ⇒ (i ∈ open ⇒ front′ = i) ∧ (i ∉ open ⇒ order′ = order))",
                |_, before: &Panels, action, after| match action {
                    Action::Select(id) if before.0.iter().any(|p| p == id) => {
                        after.front() == Some(*id)
                    }
                    Action::Select(_) => before == after,
                    _ => true,
                },
            ),
            Rule::<Self>::step(
                "the most recently shown remaining panel returns",
                "□ (close(i) ⇒ i ∉ open′ ∧ front′ = last(order ∖ {i}))",
                |_, before: &Panels, action, after| match action {
                    Action::CloseOrRemove(id) => {
                        !after.0.iter().any(|p| p == id)
                            && after.front()
                                == before.0.iter().rev().find(|p| *p != id).map(String::as_str)
                    }
                    _ => true,
                },
            ),
            Rule::<Self>::step(
                "other tabs keep their order",
                "□ (action(i) ⇒ order′ ∖ {i} = order ∖ {i})",
                |_, before: &Panels, action, after| {
                    let (Action::OpenOrUpdate(id) | Action::CloseOrRemove(id) | Action::Select(id)) =
                        action;
                    before
                        .0
                        .iter()
                        .filter(|p| *p != id)
                        .eq(after.0.iter().filter(|p| *p != id))
                },
            ),
        ]
    }
}

#[test]
fn views_and_tab_clicks_in_every_order() {
    check(&Tabs);
}
