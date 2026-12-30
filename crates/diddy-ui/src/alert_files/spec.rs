use diddy_spec::{Model, Rule, check};

use super::*;

struct Writer;

#[derive(Clone, Debug, Default)]
struct State {
    batch: Batch<(u8, u8)>,
    volume: u8,
    contents: u8,
    writing: Option<(u8, u8)>,
    failed: bool,
    overlap: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Volume,
    Replace,
    Fail,
    Finish,
    Request,
}

impl Model for Writer {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.volume < 2 {
            actions.push(Action::Volume);
        }
        if s.contents < 2 {
            actions.push(Action::Replace);
        }
        if s.writing.is_some() {
            actions.push(Action::Finish);
            if !s.failed {
                actions.push(Action::Fail);
            }
        } else if s.batch.ready(s.volume).is_none() {
            actions.push(Action::Request);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Finish | Action::Request)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Volume => s.volume += 1,
            Action::Replace => {
                s.contents += 1;
                s.batch.invalidate();
            }
            Action::Finish | Action::Fail => {
                let files = s.writing.take().expect("writer");
                let failed = matches!(action, Action::Fail);
                s.failed |= failed;
                s.batch.finish(s.volume, (!failed).then_some(files));
                return;
            }
            Action::Request => {}
        }
        if s.batch.start(s.volume) {
            s.overlap |= s.writing.replace((s.volume, s.contents)).is_some();
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only one writer owns the folder",
                "□ ¬overlap",
                |_, s: &State| !s.overlap,
            ),
            Rule::always(
                "only current files are ready",
                "□ (ready ⇒ current)",
                |_, s: &State| {
                    s.batch
                        .ready(s.volume)
                        .is_none_or(|value| *value == (s.volume, s.contents) && s.writing.is_none())
                },
            ),
            Rule::settled(
                "a retry publishes the latest files",
                "◇□ ready",
                |_, s: &State| s.batch.ready(s.volume) == Some(&(s.volume, s.contents)),
            ),
        ]
    }
}

#[test]
fn changes_and_failures_during_writes() {
    check(&Writer);
}
