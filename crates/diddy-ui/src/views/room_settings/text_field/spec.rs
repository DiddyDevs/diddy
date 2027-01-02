//! The name of a room is typed and saved while others change it, in every order: what was typed
//! stays, and the field says when saving it would replace a name the user has not seen.

use diddy_spec::{Model, Rule, check};

use super::*;

struct Name;

#[derive(Clone, Debug)]
struct State {
    field: TextField,
    typed: String,
    /// What the field received last.
    now: String,
    /// The names that come with the next syncs, in the order of the server.
    arriving: Vec<String>,
    /// The save without an answer.
    request: Option<String>,
    /// The name the user began to change, saved or took over last.
    began: String,
    /// Whether it is another one by now.
    behind: bool,
    texts: u8,
    saves: u8,
    elsewhere: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Type,
    Save,
    Answer(bool),
    /// Somebody else, or another device, changes the name.
    ChangeElsewhere,
    Arrive,
    TakeNewer,
}

impl Model for Name {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut field = TextField::default();
        field.receive("", "old");
        State {
            field,
            typed: "old".into(),
            now: "old".into(),
            arriving: Vec::new(),
            request: None,
            began: "old".into(),
            behind: false,
            texts: 0,
            saves: 0,
            elsewhere: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.texts < 3 {
            actions.push(Action::Type);
        }
        if s.elsewhere < 2 {
            actions.push(Action::ChangeElsewhere);
        }
        if s.request.is_some() {
            actions.extend([Action::Answer(true), Action::Answer(false)]);
        } else if s.typed != s.now && s.saves < 2 {
            actions.push(Action::Save);
        }
        if !s.arriving.is_empty() {
            actions.push(Action::Arrive);
        }
        if s.field.newer(&s.typed).is_some() {
            actions.push(Action::TakeNewer);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(_) | Action::Arrive)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Type => {
                s.typed = format!("new {}", s.texts);
                s.texts += 1;
            }
            // As `RoomSettingsDialog::save_text`.
            Action::Save => {
                s.saves += 1;
                s.request = Some(s.typed.clone());
                s.field.save(&s.typed);
            }
            Action::Answer(saved) => {
                let sent = s.request.take().unwrap();
                if saved {
                    s.arriving.push(sent);
                } else {
                    s.field.save_failed();
                }
            }
            Action::ChangeElsewhere => {
                s.arriving.push(format!("elsewhere {}", s.elsewhere));
                s.elsewhere += 1;
            }
            // As `GeneralState::apply`.
            Action::Arrive => {
                let next = s.arriving.remove(0);
                if next != s.now && (s.typed == s.now || s.field.saving.is_some()) {
                    s.began.clone_from(&next);
                }
                s.behind = next != s.began;
                s.now.clone_from(&next);
                if s.field.receive(&s.typed, &next) {
                    s.typed = next;
                }
            }
            // As `RoomSettingsDialog::take_newer`.
            Action::TakeNewer => {
                s.typed = s.field.newer(&s.typed).unwrap().to_owned();
                s.field.take_newer();
                s.began.clone_from(&s.typed);
                s.behind = false;
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a field says when its value was changed under what is typed",
                "□ (¬saving ∧ typed ≠ now ⇒ (hint ⇔ behind))",
                |_, s: &State| {
                    s.field.saving.is_some()
                        || s.typed == s.now
                        || s.field.newer(&s.typed).is_some() == s.behind
                },
            ),
            Rule::step(
                "a new value leaves what is typed",
                "□ (arrive ∧ typed ∉ {now, saving} ⇒ typed′ = typed)",
                |_, s: &State, action, after: &State| {
                    !matches!(action, Action::Arrive)
                        || s.field.saving.as_ref() == Some(&s.typed)
                        || s.typed == s.now
                        || after.typed == s.typed
                },
            ),
            Rule::step(
                "the new value in a field leaves nothing to save",
                "□ (takeNewer ⇒ typed′ = now ∧ ¬hint′)",
                |_, _, action, after: &State| {
                    !matches!(action, Action::TakeNewer)
                        || (after.typed == after.now && after.field.newer(&after.typed).is_none())
                },
            ),
        ]
    }
}

#[test]
fn a_value_is_changed_by_several() {
    check(&Name);
}
