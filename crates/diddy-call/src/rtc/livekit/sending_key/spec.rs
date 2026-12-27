//! Nothing is sent with an old key, in every order in which keys change, LiveKit publishes the
//! track again, and we hear of it.

use diddy_spec::{Model, Rule, check};

use super::*;

const ME: &str = "me";
const LAST_KEY: u8 = 2;
const LAST_TRACK: u8 = 2;

struct Track;

#[derive(Clone, Debug)]
struct State {
    keys: SendingKeys,
    gate: KeyGate,
    /// The key that was last chosen.
    key: u8,
    /// How often the track was published again.
    track: u8,
    /// The key LiveKit encrypts it with.
    encrypts_with: u8,
    /// We still have to set the key: it changed, or the track did.
    due: bool,
    /// We are about to set the key of this track.
    setting: Option<u8>,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    KeyChanges,
    PublishedAgain,
    /// Looks up the track, and then sets its key. It can be published again in between.
    LookUp,
    Set,
}

fn name(track: u8) -> String {
    format!("TR_{track}")
}

impl Model for Track {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            keys: SendingKeys::default(),
            gate: KeyGate::default(),
            key: 0,
            track: 0,
            encrypts_with: 0,
            due: true,
            setting: None,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.key < LAST_KEY && s.setting.is_none() {
            actions.push(Action::KeyChanges);
        }
        if s.track < LAST_TRACK {
            actions.push(Action::PublishedAgain);
        }
        if s.setting.is_some() {
            actions.push(Action::Set);
        } else if s.due {
            actions.push(Action::LookUp);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::LookUp | Action::Set)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::KeyChanges => {
                s.key += 1;
                s.keys.choose(ME, s.key);
                s.due = true;
            }
            Action::PublishedAgain => {
                s.track += 1;
                s.encrypts_with = 0;
                s.due = true;
            }
            Action::LookUp => {
                s.setting = Some(s.track);
                s.due = false;
            }
            Action::Set => {
                if let Some(track) = s.setting.take() {
                    if track == s.track {
                        s.encrypts_with = s.keys.index(ME);
                    }
                    s.gate.keyed(&name(track));
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "what is sent has the current key",
                "□ (open ∧ ¬due ∧ ¬setting ⇒ encrypts_with = key)",
                |_, s: &State| {
                    !s.gate.is_open(&name(s.track))
                        || s.due
                        || s.setting.is_some()
                        || s.encrypts_with == s.key
                },
            ),
            Rule::step(
                "a track published again sends nothing at first",
                "□ (PublishedAgain ⇒ ¬open′)",
                |_, _, action, after: &State| {
                    !matches!(action, Action::PublishedAgain)
                        || !after.gate.is_open(&name(after.track))
                },
            ),
            Rule::settled(
                "in the end the track is heard, with the current key",
                "◇□ (open ∧ encrypts_with = key)",
                |_, s: &State| s.gate.is_open(&name(s.track)) && s.encrypts_with == s.key,
            ),
            Rule::possible(
                "a track that was published again has a later key",
                "∃◇ (open ∧ track > 0 ∧ encrypts_with > 0)",
                |_, s: &State| s.gate.is_open(&name(s.track)) && s.track > 0 && s.encrypts_with > 0,
            ),
        ]
    }
}

#[test]
fn nothing_is_sent_with_an_old_key() {
    check(&Track);
}
