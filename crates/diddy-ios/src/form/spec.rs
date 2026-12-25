//! The fields of iOS and of the app in every order in which somebody types, the app changes a text
//! or the focus, a password manager moves on and the app is drawn.

use diddy_spec::{Model, Rule, check};

use super::*;

const TEXTS: [&str; 3] = ["", "a", "ab"];
const STEPS: u8 = 4;

struct SignIn;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Side {
    texts: [&'static str; 2],
    focused: Option<u64>,
}

#[derive(Clone, Debug, Default)]
struct State {
    form: Form,
    app: Side,
    ios: Side,
    /// Which fields of iOS exist.
    there: [bool; 2],
    shown: bool,
    /// The app changed since it was drawn.
    dirty: bool,
    steps: u8,
    /// A text somebody typed did not arrive in the app, or was taken back.
    lost: bool,
    filled: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// Into the field that has the keyboard.
    Type(&'static str),
    /// iOS gives the keyboard to another field.
    MoveOn(u64),
    AppWrites(u64, &'static str),
    AppFocuses(Option<u64>),
    Show(bool),
    Draw,
}

fn text(name: &str) -> &'static str {
    TEXTS.iter().find(|text| **text == name).expect("known")
}

fn all(text: &str) -> Range<usize> {
    text.len()..text.len()
}

impl Model for SignIn {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            shown: true,
            dirty: true,
            ..State::default()
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.dirty {
            actions.push(Action::Draw);
        }
        if s.steps == STEPS {
            return actions;
        }
        if let Some(id) = s.ios.focused {
            let there = s.ios.texts[id as usize];
            let others = TEXTS.into_iter().filter(|text| *text != there);
            actions.extend(others.map(Action::Type));
        }
        for id in 0..2 {
            if s.there[id as usize] && s.ios.focused.is_some() && s.ios.focused != Some(id) {
                actions.push(Action::MoveOn(id));
            }
            actions.extend(TEXTS.map(|text| Action::AppWrites(id, text)));
            actions.push(Action::AppFocuses(Some(id)));
        }
        actions.push(Action::AppFocuses(None));
        actions.push(Action::Show(!s.shown));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Draw)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        if !matches!(action, Action::Draw) {
            s.steps += 1;
        }
        match *action {
            Action::Type(typed) => {
                let id = s.ios.focused.expect("has the keyboard");
                s.ios.texts[id as usize] = typed;
                if s.form.typed(id, typed, all(typed)) {
                    s.app.texts[id as usize] = typed;
                    s.dirty = true;
                }
                s.lost |= s.app.texts[id as usize] != typed;
                s.filled |= s.app.texts.iter().all(|text| !text.is_empty());
            }
            Action::MoveOn(id) => {
                s.ios.focused = Some(id);
                if s.form.began(id) {
                    s.app.focused = Some(id);
                    s.dirty = true;
                }
            }
            Action::AppWrites(id, written) => {
                s.app.texts[id as usize] = written;
                s.dirty = true;
            }
            Action::AppFocuses(id) => {
                s.app.focused = id;
                s.dirty = true;
            }
            Action::Show(shown) => {
                s.shown = shown;
                s.dirty = true;
            }
            Action::Draw => {
                s.dirty = false;
                let drawn: Vec<Drawn> = (0..2)
                    .filter(|_| s.shown)
                    .map(|id| {
                        let text = s.app.texts[id as usize];
                        Drawn {
                            id,
                            text: text.to_owned(),
                            selection: all(text),
                            focused: s.app.focused == Some(id),
                        }
                    })
                    .collect();
                for order in s.form.drawn(&drawn) {
                    match order {
                        Order::Add(id) => {
                            s.there[id as usize] = true;
                            s.ios.texts[id as usize] = "";
                        }
                        Order::Remove(id) => {
                            s.there[id as usize] = false;
                            if s.ios.focused == Some(id) {
                                s.ios.focused = None;
                            }
                        }
                        Order::Write { id, text: written } => {
                            s.ios.texts[id as usize] = text(&written);
                        }
                        Order::Select { .. } => {}
                        Order::Focus(id) => s.ios.focused = id,
                    }
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "what is typed arrives in the app at once",
                "□ ¬lost",
                |_, s: &State| !s.lost,
            ),
            Rule::step(
                "drawing the app never changes what was typed",
                "□ (draw ⇒ app′ = app)",
                |_, s: &State, action, next: &State| {
                    !matches!(action, Action::Draw) || s.app == next.app
                },
            ),
            Rule::settled(
                "in the end both have the same text and focus",
                "◇□ (shown ⇒ ios = app)",
                |_, s: &State| !s.shown || (s.ios == s.app && s.there == [true; 2]),
            ),
            Rule::settled(
                "no field outlives the sign-in",
                "◇□ (¬shown ⇒ there = ∅)",
                |_, s: &State| s.shown || (s.there == [false; 2] && s.ios.focused.is_none()),
            ),
            Rule::possible(
                "both fields are filled in",
                "∃◇ filled",
                |_, s: &State| s.filled,
            ),
        ]
    }
}

#[test]
fn the_fields_of_ios_and_of_the_app_agree() {
    check(&SignIn);
}
