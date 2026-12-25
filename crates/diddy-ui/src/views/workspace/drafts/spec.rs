//! Nothing that was typed is lost and nothing ends up in another room, in every
//! order in which the user changes rooms and the answers to sending and
//! scheduling arrive.

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::unsent_model::{UnsentFile, UnsentMessages};

const ROOMS: [&str; 2] = ["!a:x", "!b:x"];
/// Every message is one of these, so that it is known wherever it turns up.
const WORDS: [&str; 2] = ["one", "two"];

struct Composer;

#[derive(Clone, Debug)]
struct Request {
    room: usize,
    written: Unsent,
    /// Scheduling leaves the text in the composer until it is done.
    schedule: bool,
}

#[derive(Clone, Debug)]
struct State {
    open: usize,
    composer: Draft,
    staged: bool,
    drafts: Drafts,
    waiting: UnsentMessages,
    requests: Vec<Request>,
    /// The room each of [`WORDS`] was typed in.
    typed: Vec<usize>,
    /// Sent, or thrown away by the user.
    gone: Vec<&'static str>,
    changes: u8,
    sends: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Type,
    /// Attach a file.
    Stage,
    Open(usize),
    Send,
    Schedule,
    Answer(usize, bool),
    PutBack(u64),
    Discard(u64),
}

fn place(room: usize) -> Place {
    Place {
        account: "@me:x".into(),
        room_id: ROOMS[room].into(),
        thread_root: None,
    }
}

impl State {
    /// As `Workspace::sync_draft`.
    fn sync(&mut self) {
        self.drafts.set(ROOMS[self.open], self.composer.clone());
    }

    /// As `Workspace::restore_draft`.
    fn restore(&mut self) {
        self.composer = self
            .drafts
            .get(ROOMS[self.open])
            .cloned()
            .unwrap_or_default();
    }

    /// As `Workspace::put_back`.
    fn put_back(&mut self, room: usize, message: Unsent) {
        self.staged |= !message.files.is_empty();
        self.sync();
        self.drafts.add(ROOMS[room], message.into());
        if room == self.open {
            self.restore();
        }
    }

    fn done(&mut self, text: &str) {
        self.gone
            .extend(WORDS.into_iter().filter(|word| text.contains(word)));
    }

    /// What is written in `room`, wherever it is kept.
    fn texts(&self, room: usize) -> Vec<String> {
        let mut texts: Vec<_> = self
            .waiting
            .at(&place(room))
            .map(|(_, message)| message.text.clone())
            .collect();
        texts.extend(
            self.requests
                .iter()
                .filter(|request| request.room == room)
                .map(|request| request.written.text.clone()),
        );
        texts.push(if room == self.open {
            self.composer.text.clone()
        } else {
            let draft = self.drafts.get(ROOMS[room]);
            draft.map(|draft| draft.text.clone()).unwrap_or_default()
        });
        texts
    }

    fn holds(&self, room: usize, word: &str) -> bool {
        self.texts(room).iter().any(|text| text.contains(word))
    }
}

impl Model for Composer {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            open: 0,
            composer: Draft::default(),
            staged: false,
            drafts: Drafts::default(),
            waiting: UnsentMessages::default(),
            requests: Vec::new(),
            typed: Vec::new(),
            gone: Vec::new(),
            changes: 0,
            sends: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.requests.len())
            .flat_map(|at| [Action::Answer(at, true), Action::Answer(at, false)])
            .collect();
        if s.typed.len() < WORDS.len() {
            actions.push(Action::Type);
        }
        if s.changes < 2 {
            actions.push(Action::Open(1 - s.open));
        }
        let text = !s.composer.text.is_empty();
        // Or a message could fail and be sent again for ever.
        if s.sends < 3 {
            if text || s.staged {
                actions.push(Action::Send);
            }
            // One file at most, or there would be too many states.
            if text && !s.staged {
                actions.push(Action::Stage);
                // The dialog is in the way of a second one.
                if !s.requests.iter().any(|request| request.schedule) {
                    actions.push(Action::Schedule);
                }
            }
        }
        for (id, _) in s.waiting.at(&place(s.open)) {
            actions.extend([Action::PutBack(id), Action::Discard(id)]);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(..))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Type => {
                s.composer.text += WORDS[s.typed.len()];
                s.typed.push(s.open);
                s.sync();
            }
            Action::Stage => s.staged = true,
            Action::Open(room) => {
                s.changes += 1;
                s.sync();
                s.open = room;
                s.staged = false;
                s.restore();
            }
            Action::Send => {
                s.sends += 1;
                let file = UnsentFile {
                    name: "file".into(),
                    size: 1,
                    source: diddy_core::AttachmentSource::Path("file".into()),
                    spoiler: false,
                };
                let written = Unsent {
                    text: std::mem::take(&mut s.composer).text,
                    files: std::mem::take(&mut s.staged)
                        .then_some(file)
                        .into_iter()
                        .collect(),
                    ..Unsent::default()
                };
                s.sync();
                s.requests.push(Request {
                    room: s.open,
                    written,
                    schedule: false,
                });
            }
            Action::Schedule => {
                s.sends += 1;
                s.requests.push(Request {
                    room: s.open,
                    written: Unsent {
                        text: s.composer.text.clone(),
                        ..Unsent::default()
                    },
                    schedule: true,
                });
            }
            Action::Answer(at, sent) => {
                let Request {
                    room,
                    written,
                    schedule,
                } = s.requests.remove(at);
                s.sync();
                if sent {
                    s.done(&written.text);
                    // As `Workspace::forget_sent`.
                    if schedule && s.drafts.sent(ROOMS[room], &written.into()) && room == s.open {
                        s.restore();
                    }
                } else if !schedule {
                    // As `Workspace::not_sent`.
                    let open = room == s.open;
                    if s.drafts
                        .takes(ROOMS[room], &written, open, open && s.staged)
                    {
                        s.put_back(room, written);
                    } else {
                        s.waiting.keep(place(room), written);
                    }
                }
            }
            Action::PutBack(id) => {
                if let Some(message) = s.waiting.take(id) {
                    s.put_back(s.open, message);
                }
            }
            Action::Discard(id) => {
                if let Some(message) = s.waiting.take(id) {
                    s.done(&message.text);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "nothing typed is lost",
                "□ (typed(w, r) ⇒ gone(w) ∨ holds(r, w))",
                |_, s: &State| {
                    s.typed
                        .iter()
                        .zip(WORDS)
                        .all(|(&room, word)| s.gone.contains(&word) || s.holds(room, word))
                },
            ),
            Rule::always(
                "nothing lands in another room",
                "□ (holds(r, w) ⇒ typed(w, r))",
                |_, s: &State| {
                    s.typed
                        .iter()
                        .zip(WORDS)
                        .all(|(&room, word)| !s.holds(1 - room, word))
                },
            ),
            Rule::step(
                "an answer leaves alone what is being written",
                "□ (answer ∧ composer ∉ {∅, sent} ⇒ composer′ = composer)",
                |_, s: &State, action, after: &State| {
                    let Action::Answer(at, sent) = action else {
                        return true;
                    };
                    let request = &s.requests[*at];
                    let own = *sent
                        && request.schedule
                        && request.room == s.open
                        && request.written.text == s.composer.text;
                    (s.composer.text.is_empty() && !s.staged)
                        || own
                        || (after.composer == s.composer && after.staged == s.staged)
                },
            ),
            Rule::possible(
                "a message waits for a composer that is in use",
                "∃◇ (waiting ≠ ∅)",
                |_, s: &State| (0..2).any(|room| s.waiting.at(&place(room)).next().is_some()),
            ),
            Rule::possible(
                "a message is a draft again in a room that was left",
                "∃◇ (draft(r) = sent ∧ r ≠ open)",
                |_, s: &State| {
                    s.requests.is_empty()
                        && s.gone.is_empty()
                        && s.changes == 1
                        && s.drafts.get(ROOMS[0]).is_some()
                },
            ),
        ]
    }
}

#[test]
fn nothing_typed_is_lost() {
    check(&Composer);
}
