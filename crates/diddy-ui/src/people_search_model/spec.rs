//! The people picker's search, in every order in which one types, the typing
//! pauses, the directory answers, somebody is picked or taken back, and the
//! dialog closes and opens again.

use diddy_core::UserSuggestion;
use diddy_spec::{Model, Rule, check};

use super::*;
use crate::create_model::people_rows;

struct Picking;

const TEXTS: [&str; 4] = ["", "b", "bo", "z"];

fn person(name: &str) -> UserSuggestion {
    UserSuggestion {
        user_id: format!("@{name}:x"),
        display_name: None,
        avatar_url: None,
    }
}

fn matches(person: &UserSuggestion, typed: &str) -> bool {
    person.user_id.contains(typed)
}

fn directory(term: &str) -> Vec<UserSuggestion> {
    ["bea", "bob", "zed"]
        .into_iter()
        .map(person)
        .filter(|p| matches(p, term))
        .collect()
}

/// A question on its way: from which opening of the dialog, with its ticket
/// and term.
type Question = (u8, u64, String);

#[derive(Clone, Debug)]
struct State {
    /// `None` while the dialog is closed.
    search: Option<Search>,
    opening: u8,
    field: &'static str,
    chosen: Vec<UserSuggestion>,
    /// Questions waiting for the typing to pause, and asked ones.
    pausing: Vec<Question>,
    asked: Vec<Question>,
    edits: u8,
    moves: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Type(&'static str),
    Pause(usize),
    Answer(usize),
    Down,
    Enter,
    TakeBack,
    Close,
    Open,
}

impl State {
    /// What the picker lists: nobody is a recent contact here, so all of it
    /// comes from the directory and the typed ID.
    fn rows(&self) -> Vec<UserSuggestion> {
        let Some(search) = &self.search else {
            return Vec::new();
        };
        let chosen: Vec<&str> = self.chosen.iter().map(|p| p.user_id.as_str()).collect();
        people_rows(&[], search.found(), self.field, &chosen, None)
    }

    fn highlighted(&self) -> Option<UserSuggestion> {
        let ix = self.search.as_ref()?.highlighted()?;
        self.rows().get(ix).cloned()
    }

    fn type_in(&mut self, text: &'static str) {
        self.field = text;
        if let Some(search) = &mut self.search
            && let Some((ticket, term)) = search.typed(text)
        {
            self.pausing.push((self.opening, ticket, term));
        }
    }
}

impl Model for Picking {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            search: Some(Search::default()),
            opening: 0,
            field: "",
            chosen: Vec::new(),
            pausing: Vec::new(),
            asked: Vec::new(),
            edits: 0,
            moves: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<Action> = (0..s.pausing.len()).map(Action::Pause).collect();
        actions.extend((0..s.asked.len()).map(Action::Answer));
        if s.search.is_none() {
            if s.opening < 1 {
                actions.push(Action::Open);
            }
            return actions;
        }
        actions.push(Action::Close);
        if s.edits < 3 {
            actions.extend(
                TEXTS
                    .into_iter()
                    .filter(|t| *t != s.field)
                    .map(Action::Type),
            );
        }
        if s.moves < 1 {
            actions.push(Action::Down);
        }
        if s.highlighted().is_some() {
            actions.push(Action::Enter);
        }
        if s.field.is_empty() && !s.chosen.is_empty() {
            actions.push(Action::TakeBack);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Pause(_) | Action::Answer(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Type(text) => {
                s.edits += 1;
                s.type_in(text);
            }
            Action::Pause(ix) => {
                let question = s.pausing.remove(ix);
                // A closed picker is gone, with whatever it was about to ask.
                if question.0 == s.opening
                    && s.search.as_ref().is_some_and(|x| x.current(question.1))
                {
                    s.asked.push(question);
                }
            }
            Action::Answer(ix) => {
                let (opening, ticket, term) = s.asked.remove(ix);
                if opening == s.opening
                    && let Some(search) = &mut s.search
                {
                    search.answered(ticket, directory(&term));
                }
            }
            Action::Down => {
                s.moves += 1;
                let count = s.rows().len();
                if let Some(search) = &mut s.search {
                    search.step(true, count);
                }
            }
            Action::Enter => {
                if let Some(picked) = s.highlighted() {
                    s.chosen.push(picked);
                    s.type_in("");
                }
            }
            Action::TakeBack => {
                s.chosen.pop();
            }
            Action::Close => {
                s.search = None;
                s.chosen.clear();
                s.field = "";
            }
            Action::Open => {
                s.opening += 1;
                s.search = Some(Search::default());
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "what the directory found was found for what is in the field",
                "□ (∀ p ∈ found: p matches field)",
                |_, s: &State| {
                    s.search
                        .as_ref()
                        .is_none_or(|x| x.found().iter().all(|p| matches(p, s.field)))
                },
            ),
            Rule::step(
                "Enter picks somebody who matches the field",
                "□ (Enter ⇒ picked matches field)",
                |_, before: &State, action, _| {
                    !matches!(action, Action::Enter)
                        || before
                            .highlighted()
                            .is_some_and(|p| matches(&p, before.field))
                },
            ),
            Rule::step(
                "an answer never changes whom Enter picks",
                "□ (Answer ∧ highlighted = p ⇒ highlighted′ = p)",
                |_, before: &State, action, after: &State| {
                    !matches!(action, Action::Answer(_))
                        || before
                            .highlighted()
                            .is_none_or(|p| after.highlighted() == Some(p))
                },
            ),
            Rule::settled(
                "the last text typed gets its answer",
                "◇□ (open ∧ field ≠ \"\" ⇒ found = directory(field))",
                |_, s: &State| {
                    s.field.is_empty()
                        || s.search
                            .as_ref()
                            .is_none_or(|x| x.found() == directory(s.field))
                },
            ),
            Rule::always(
                "nobody is chosen twice",
                "□ (chosen is a set)",
                |_, s: &State| {
                    s.chosen
                        .iter()
                        .enumerate()
                        .all(|(ix, p)| !s.chosen[..ix].contains(p))
                },
            ),
            Rule::possible("two are picked", "∃◇ (|chosen| = 2)", |_, s: &State| {
                s.chosen.len() == 2
            }),
        ]
    }
}

#[test]
fn a_late_answer_never_gets_somebody_else_picked() {
    check(&Picking);
}
