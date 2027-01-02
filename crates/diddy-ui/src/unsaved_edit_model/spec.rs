//! Two messages of a thread are edited in its composer, which holds a draft, while the thread is
//! closed and opened, saves are answered and a message is deleted, in every order: the text of an
//! edit is not lost and never becomes a message, and the draft stays as it was.

use diddy_core::ItemKind;
use diddy_spec::{Model, Rule, check};

use super::*;
use crate::message_model::tests::event;
use crate::thread_composer_model::ThreadComposer;
use crate::unsent_model::{Place, Unsent, UnsentMessages};

/// What was being written when the thread was opened first.
const DRAFT: &str = "half a thought";

struct Thread;

/// What a `ThreadPanel` holds, as far as it matters here.
#[derive(Clone, Debug)]
struct Panel {
    /// Which of all opened panels it is.
    opening: u8,
    writing: ThreadComposer,
    typed: String,
    /// The edit came back with the panel, and nothing was typed since.
    untouched: bool,
}

#[derive(Clone, Debug)]
struct State {
    edits: UnsavedEdits,
    panel: Option<Panel>,
    /// The draft while the thread is closed.
    draft: Unsent,
    waiting: UnsentMessages,
    /// Saves without an answer, and the panel they are from.
    saves: Vec<(u8, Unsent)>,
    /// What each message says; `None` once it is deleted.
    says: [Option<String>; 2],
    /// What the user typed last for each message and neither saved nor cancelled.
    typed: [Option<String>; 2],
    /// The message that was being edited when the thread was closed.
    left: Option<usize>,
    openings: u8,
    texts: u8,
    edited: u8,
    submits: u8,
    replied: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open,
    Close,
    Edit(usize),
    Type,
    Reply,
    Cancel,
    Save,
    Answer(usize, bool),
    Delete(usize),
}

fn here() -> EditPlace {
    EditPlace {
        room_id: "!a:x".into(),
        thread_root: Some("$t".into()),
    }
}

fn place() -> Place {
    Place {
        account: "@me:x".into(),
        room_id: "!a:x".into(),
        thread_root: Some("$t".into()),
    }
}

fn reply() -> ComposerMode {
    ComposerMode::Reply {
        event_id: "$r".into(),
        sender: "Al".into(),
        sender_id: "@al:x".into(),
        snippet: "hey".into(),
    }
}

/// The message with this ID.
fn number(event_id: &str) -> usize {
    usize::from(event_id == "$1")
}

impl Panel {
    fn edit(&self) -> Option<UnsavedEdit> {
        self.writing.edit(&self.typed)
    }

    fn message(&self) -> Option<usize> {
        self.edit().map(|edit| number(&edit.event_id))
    }

    /// As `ThreadPanel::take_edit`.
    fn take_edit(&mut self, edit: UnsavedEdit) {
        self.typed = self.writing.take_edit(edit, &self.typed);
        self.untouched = false;
    }
}

impl State {
    fn event(&self, message: usize) -> EventItem {
        let ItemKind::Event(mut event) = event(&message.to_string(), true, true).kind else {
            unreachable!()
        };
        event.content = match (&self.says[message], event.content) {
            (Some(says), EventContent::Message { style, .. }) => EventContent::Message {
                style,
                body: says.clone(),
                formatted_html: None,
                edited: true,
            },
            _ => EventContent::Redacted { reason: None },
        };
        event
    }

    /// As `ThreadPanel::keep_edit`.
    fn keep(&mut self) {
        if let Some(edit) = self.panel.as_ref().and_then(Panel::edit) {
            self.edits.keep(&here(), edit);
        }
    }

    /// As `ThreadPanel::cancel_mode`.
    fn cancel(&mut self) {
        let Some(panel) = &mut self.panel else {
            return;
        };
        if let Some(edit) = panel.edit() {
            self.edits.forget(&here(), &edit.event_id);
        }
        if let Some(text) = panel.writing.cancel() {
            panel.typed = text;
        }
    }

    /// As `ThreadPanel::follow_edited`.
    fn follow(&mut self) {
        let Some(panel) = &self.panel else {
            return;
        };
        let (Some(edit), Some(message)) = (panel.edit(), panel.message()) else {
            return;
        };
        let Some(edit) = edit.follow(&self.event(message), None, panel.untouched) else {
            self.cancel();
            return;
        };
        if let Some(panel) = &mut self.panel {
            panel.writing.take_edit(edit, "");
        }
    }
}

impl Model for Thread {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            edits: UnsavedEdits::default(),
            panel: None,
            draft: Unsent {
                text: DRAFT.into(),
                ..Unsent::default()
            },
            waiting: UnsentMessages::default(),
            saves: Vec::new(),
            says: [0, 1].map(|message| Some(format!("old {message}"))),
            typed: [None, None],
            left: None,
            openings: 0,
            texts: 0,
            edited: 0,
            submits: 0,
            replied: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.saves.len())
            .flat_map(|at| [Action::Answer(at, true), Action::Answer(at, false)])
            .collect();
        // One is enough, or there would be too many states.
        if s.says.iter().all(Option::is_some) {
            actions.extend([Action::Delete(0), Action::Delete(1)]);
        }
        let Some(panel) = &s.panel else {
            if s.openings < 3 {
                actions.push(Action::Open);
            }
            return actions;
        };
        actions.push(Action::Close);
        let edited = panel.message();
        for (message, says) in s.says.iter().enumerate() {
            if s.edited < 3 && says.is_some() && edited != Some(message) {
                actions.push(Action::Edit(message));
            }
        }
        if !s.replied {
            actions.push(Action::Reply);
        }
        if let Some(message) = edited {
            actions.push(Action::Cancel);
            if s.texts < 2 {
                actions.push(Action::Type);
            }
            if s.typed[message].as_ref() == Some(&panel.typed) && s.submits < 2 {
                actions.push(Action::Save);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(..))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            // As `Workspace::open_thread` and `ThreadPanel::restore`.
            Action::Open => {
                s.openings += 1;
                let mut writing = ThreadComposer::default();
                let typed = writing.put_back(std::mem::take(&mut s.draft), "");
                let mut panel = Panel {
                    opening: s.openings,
                    writing,
                    typed,
                    untouched: false,
                };
                if let Some(edit) = s.edits.open(&here()).cloned() {
                    panel.take_edit(edit);
                    panel.untouched = true;
                }
                s.panel = Some(panel);
                s.follow();
            }
            // As `Workspace::dismiss_thread`.
            Action::Close => {
                s.keep();
                let panel = s.panel.take().unwrap();
                let (mode, text) = panel.writing.draft(&panel.typed);
                s.draft = Unsent {
                    text: text.to_owned(),
                    mode: mode.clone(),
                    ..Unsent::default()
                };
                let edited = panel.message();
                s.left = edited.filter(|&message| s.typed[message].as_ref() == Some(&panel.typed));
            }
            // As `ThreadPanel::begin_edit`.
            Action::Edit(message) => {
                s.edited += 1;
                s.keep();
                let now = UnsavedEdit::of(&s.event(message)).unwrap();
                let edit = s.edits.begin(&here(), now);
                s.panel.as_mut().unwrap().take_edit(edit);
                s.keep();
            }
            Action::Type => {
                let panel = s.panel.as_mut().unwrap();
                let message = panel.message().unwrap();
                panel.typed = format!("new {message} {}", s.texts);
                panel.untouched = false;
                s.typed[message] = Some(panel.typed.clone());
                s.texts += 1;
                s.keep();
            }
            // As `ThreadPanel::begin_reply`.
            Action::Reply => {
                s.replied = true;
                s.keep();
                let panel = s.panel.as_mut().unwrap();
                if panel.writing.is_editing() {
                    s.edits.set_aside(&here());
                }
                if let Some(text) = panel.writing.begin_reply(reply()) {
                    panel.typed = text;
                }
            }
            Action::Cancel => {
                let message = s.panel.as_ref().and_then(Panel::message).unwrap();
                s.typed[message] = None;
                s.cancel();
            }
            // As `ThreadPanel::submit`.
            Action::Save => {
                s.submits += 1;
                let panel = s.panel.as_mut().unwrap();
                let edit = panel.edit().unwrap();
                let written = Unsent {
                    text: edit.text.clone(),
                    mode: edit.mode(),
                    ..Unsent::default()
                };
                s.edits.forget(&here(), &edit.event_id);
                panel.typed = panel.writing.sent();
                s.saves.push((panel.opening, written));
            }
            // As `ThreadPanel::not_sent`; a panel that is gone takes nothing.
            Action::Answer(at, saved) => {
                let (opening, sent) = s.saves.remove(at);
                let ComposerMode::Edit { event_id, .. } = &sent.mode else {
                    unreachable!()
                };
                let message = number(event_id);
                let edited_since = s.edits.get(&here(), event_id).is_some();
                if saved {
                    if s.says[message].is_some() {
                        s.says[message] = Some(sent.text.clone());
                    }
                    if s.typed[message].as_ref() == Some(&sent.text) {
                        s.typed[message] = None;
                    }
                    s.follow();
                } else if let Some(panel) = &mut s.panel
                    && panel.opening == opening
                    && !edited_since
                    && panel.writing.takes(&sent, &panel.typed, false)
                {
                    // What did not go out is being typed again, unless its message is gone.
                    let typed = s.says[message].as_ref().map(|_| sent.text.clone());
                    s.typed[message] = typed;
                    panel.typed = panel.writing.put_back(sent, &panel.typed);
                    panel.untouched = false;
                    s.keep();
                    s.follow();
                } else {
                    s.waiting.keep(place(), sent);
                }
            }
            Action::Delete(message) => {
                s.says[message] = None;
                s.typed[message] = None;
                s.follow();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the text of an edit in a thread is not lost",
                "□ (typed(m) = t ⇒ t ∈ {kept(m), saves(m), waiting(m)})",
                |_, s: &State| {
                    (s.typed.iter().enumerate()).all(|(message, typed)| {
                        let Some(typed) = typed else {
                            return true;
                        };
                        let kept = s.edits.get(&here(), &format!("${message}"));
                        let unsent = |sent: &Unsent| sent.text == *typed;
                        kept.is_some_and(|kept| kept.text == *typed)
                            || s.saves.iter().any(|(_, sent)| unsent(sent))
                            || s.waiting.at(&place()).any(|(_, sent)| unsent(sent))
                    })
                },
            ),
            Rule::always(
                "the draft under an edit stays and is never the text of the edit",
                "□ (draft = draft₀ ∧ (¬editing ⇒ composer = draft₀))",
                |_, s: &State| match &s.panel {
                    Some(panel) => panel.writing.draft(&panel.typed).1 == DRAFT,
                    None => s.draft.text == DRAFT,
                },
            ),
            Rule::always(
                "at most one edit of a thread is open",
                "□ |{e ∈ kept : ¬aside(e)}| ≤ 1",
                |_, s: &State| s.edits.kept.iter().filter(|kept| !kept.aside).count() <= 1,
            ),
            Rule::step(
                "a thread opens with the edit it was closed with",
                "□ (open ⇒ editing′ = (if typed(left) = t then (left, t) else ∅))",
                |_, s: &State, action, after: &State| {
                    if !matches!(action, Action::Open) {
                        return true;
                    }
                    let left = s.left.and_then(|message| s.typed[message].clone());
                    let edit = after.panel.as_ref().and_then(Panel::edit);
                    edit.map(|edit| edit.text) == left
                },
            ),
            Rule::always(
                "an edit in a thread does not outlive its message",
                "□ (editing = m ⇒ says(m) ≠ ∅)",
                |_, s: &State| {
                    let edited = s.panel.as_ref().and_then(Panel::message);
                    edited.is_none_or(|message| s.says[message].is_some())
                },
            ),
        ]
    }
}

#[test]
fn an_unsaved_edit_waits_in_its_thread() {
    check(&Thread);
}
