//! The encoder is big exactly while somebody watches, in every order in which
//! watchers come and go, the server answers, pictures are taken and the share
//! ends.

use diddy_spec::{Model, Rule, check};

use super::*;

const CHANGES: u8 = 4;

struct Share;

#[derive(Clone, Debug)]
struct State {
    demand: EncoderDemand,
    /// Somebody watches, as the server knows it.
    watched: bool,
    /// The server's last answer.
    answer: bool,
    /// What the encoder is set up for; `None` before the first picture.
    encoder: Option<Send>,
    published: bool,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    WatchersChange,
    Answer,
    Picture,
    Stop,
}

impl Model for Share {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            demand: EncoderDemand::default(),
            // Nobody has been asked yet.
            watched: false,
            answer: true,
            encoder: None,
            published: true,
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        if !s.published {
            return Vec::new();
        }
        let mut actions = vec![Action::Stop];
        if s.changes < CHANGES {
            actions.push(Action::WatchersChange);
        }
        if s.answer != s.watched {
            actions.push(Action::Answer);
        }
        // Pictures keep coming; only one that changes something counts.
        let mut next = s.clone();
        self.apply(&mut next, &Action::Picture);
        if format!("{next:?}") != format!("{s:?}") {
            actions.push(Action::Picture);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer | Action::Picture)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let send = match action {
            Action::WatchersChange => {
                s.changes += 1;
                s.watched = !s.watched;
                return;
            }
            Action::Answer => {
                s.answer = s.watched;
                return;
            }
            Action::Picture => s.demand.next(s.answer),
            Action::Stop => {
                s.published = false;
                s.demand.stop()
            }
        };
        if send != Send::Nothing {
            s.encoder = Some(send);
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "an ended share leaves no big encoder",
                "□ (¬published ⇒ encoder ≠ Picture)",
                |_, s: &State| s.published || s.encoder != Some(Send::Picture),
            ),
            Rule::settled(
                "the encoder is big exactly while somebody watches",
                "◇□ (published ⇒ (encoder = Picture ⇔ watched))",
                |_, s: &State| !s.published || (s.encoder == Some(Send::Picture)) == s.watched,
            ),
            Rule::step(
                "a watcher gets whole pictures",
                "□ (Picture ∧ answer ⇒ encoder′ = Picture)",
                |_, s: &State, action, after: &State| {
                    !matches!(action, Action::Picture)
                        || !s.answer
                        || after.encoder == Some(Send::Picture)
                },
            ),
            Rule::possible(
                "a share that was idle is watched again",
                "∃◇ (idle before ∧ encoder = Picture)",
                |_, s: &State| s.changes >= 3 && s.encoder == Some(Send::Picture),
            ),
        ]
    }
}

#[test]
fn the_encoder_is_big_only_while_somebody_watches() {
    check(&Share);
}
