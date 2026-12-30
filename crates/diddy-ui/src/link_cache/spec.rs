//! Replay short sequences of redraws and completions against a two-card cache.

use diddy_spec::{Model, Rule, check};

use super::*;

struct Cards;

#[derive(Clone, Debug)]
enum Action {
    Draw(usize),
    Answer(usize),
}

fn agrees(history: &[Action]) -> bool {
    let keys = [
        ("https://example.org/a".to_owned(), false),
        ("https://example.org/a".to_owned(), true),
        ("https://example.org/b".to_owned(), false),
    ];
    let mut ui = LinkUi::default();
    ui.cards_loading.extend(keys.iter().cloned());
    let mut order = Vec::new();
    for action in history {
        match *action {
            Action::Draw(i) => {
                let hit = ui.cached_card(&keys[i]).is_some();
                if hit != order.contains(&i) {
                    return false;
                }
                if hit {
                    order.retain(|&old| old != i);
                    order.push(i);
                } else {
                    ui.cards_loading.insert(keys[i].clone());
                }
            }
            Action::Answer(i) => {
                if !ui.cards_loading.contains(&keys[i]) {
                    return false;
                }
                ui.finish_card(keys[i].clone(), None, 2);
                order.push(i);
                if order.len() > 2 {
                    order.remove(0);
                }
            }
        }
    }
    ui.cards.len() == order.len()
        && order.iter().all(|&i| ui.cards.contains_key(&keys[i]))
        && ui.card_order.oldest_first() == order.iter().map(|&i| &keys[i]).collect::<Vec<_>>()
}

impl Model for Cards {
    type State = Vec<Action>;
    type Action = Action;

    fn start(&self) -> Self::State {
        Vec::new()
    }

    fn actions(&self, history: &Self::State) -> Vec<Action> {
        if history.len() >= 4 {
            return Vec::new();
        }
        let mut actions = Vec::new();
        for i in 0..3 {
            actions.push(Action::Draw(i));
            if !history
                .iter()
                .any(|a| matches!(a, Action::Answer(j) if *j == i))
            {
                actions.push(Action::Answer(i));
            }
        }
        actions
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, history: &mut Self::State, action: &Action) {
        history.push(action.clone());
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::<Self>::always(
            "redraws keep the most recently used cards",
            "□ cached = last_two_distinct(answers ∪ hits)",
            |_, history| agrees(history),
        )]
    }
}

#[test]
fn card_recency_follows_draws_and_answers() {
    check(&Cards);
}
