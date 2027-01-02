//! Two messages of a thread are edited in its composer, which holds a draft, while the thread is
//! closed and opened, saves are answered, those that failed are put back, and a message is changed
//! elsewhere or deleted, in every order: the text of an edit is not lost and never becomes a
//! message, it says when its message was changed, and the draft stays as it was.

use diddy_core::ItemKind;
use diddy_spec::{Model, Rule, check};

use super::*;
use crate::message_model::tests::event;
use crate::thread_composer_model::ThreadComposer;
use crate::unsent_model::{Place, Unsent, UnsentMessages};

/// What was being written when the thread was opened first.
const DRAFT: &str = "half a thought";

/// What a message says once it was changed elsewhere.
const ELSEWHERE: &str = "elsewhere";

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
    /// Whether the message was changed elsewhere since its edit began, and that one goes on.
    behind: [bool; 2],
    /// The message that was being edited when the thread was closed.
    left: Option<usize>,
    openings: u8,
    texts: u8,
    edited: u8,
    submits: u8,
    replied: bool,
    elsewhere: bool,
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
    /// The pencil in the bar above the composer.
    PutBack(u64),
    ChangeElsewhere(usize),
    Delete(usize),
    /// Goes on with the text the message got elsewhere.
    TakeNewer,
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

/// The message this was to change.
fn edited(unsent: &Unsent) -> Option<usize> {
    match &unsent.mode {
        ComposerMode::Edit { event_id, .. } => Some(number(event_id)),
        _ => None,
    }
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

    /// As `ThreadPanel::put_back`.
    fn put_back(&mut self, failed: Unsent) {
        let Some(message) = edited(&failed) else {
            return;
        };
        let Some(panel) = &mut self.panel else {
            return;
        };
        let failed = self.edits.put_back(&here(), failed);
        panel.typed = panel.writing.put_back(failed, &panel.typed);
        panel.untouched = false;
        // It is being typed again, unless its message is gone.
        self.typed[message] = self.says[message].as_ref().map(|_| panel.typed.clone());
        self.follow();
        self.keep();
    }

    /// What is said over the composer that the message was changed to, as
    /// `ThreadPanel::newer_text`.
    fn newer(&self) -> Option<UnsavedEdit> {
        let panel = self.panel.as_ref()?;
        panel.edit()?.newer(&self.event(panel.message()?))
    }

    /// As `ThreadPanel::follow_edited`.
    fn follow(&mut self) {
        self.follow_open();
        if self.panel.is_some() {
            let events = [0, 1].map(|message| self.event(message));
            let find = |id: &str| events.iter().find(|e| e.event_id.as_deref() == Some(id));
            let gone = self.edits.gone(&here().room_id, find, None);
            self.edits.forget_gone(&here().room_id, &gone);
        }
    }

    /// As `ThreadPanel::follow_open_edit`.
    fn follow_open(&mut self) {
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
            behind: [false; 2],
            left: None,
            openings: 0,
            texts: 0,
            edited: 0,
            submits: 0,
            replied: false,
            elsewhere: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.saves.len())
            .flat_map(|at| [Action::Answer(at, true), Action::Answer(at, false)])
            .collect();
        // One is enough, or there would be too many states.
        if s.says.iter().all(Option::is_some) && !s.elsewhere {
            actions.extend([Action::Delete(0), Action::Delete(1)]);
            // The two messages are alike.
            actions.push(Action::ChangeElsewhere(0));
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
        // The bar does not show during an edit.
        if edited.is_none() {
            let here = place();
            actions.extend(s.waiting.at(&here).map(|(id, _)| Action::PutBack(id)));
        }
        if s.newer().is_some() {
            actions.push(Action::TakeNewer);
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
                // One in which nothing was typed is over, and this is a new one.
                if s.edits.get(&here(), &format!("${message}")).is_none() {
                    s.behind[message] = false;
                }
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
                s.behind[message] = false;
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
                s.behind[number(&edit.event_id)] = false;
                panel.typed = panel.writing.sent();
                s.saves.push((panel.opening, written));
            }
            // As `ThreadPanel::not_sent`; a panel that is gone takes nothing.
            Action::Answer(at, saved) => {
                let (opening, sent) = s.saves.remove(at);
                let message = edited(&sent).unwrap();
                let edited_since = s.edits.get(&here(), &format!("${message}")).is_some();
                if saved {
                    if s.says[message].is_some() {
                        s.says[message] = Some(sent.text.clone());
                    }
                    if s.typed[message].as_ref() == Some(&sent.text) {
                        s.typed[message] = None;
                    }
                    s.follow();
                } else if let Some(panel) = &s.panel
                    && panel.opening == opening
                    && !edited_since
                    && panel.writing.takes(&sent, &panel.typed, false)
                {
                    s.put_back(sent);
                } else {
                    s.waiting.keep(place(), sent);
                }
            }
            Action::PutBack(id) => {
                if let Some(failed) = s.waiting.take(id) {
                    s.put_back(failed);
                }
            }
            Action::ChangeElsewhere(message) => {
                s.elsewhere = true;
                s.says[message] = Some(ELSEWHERE.into());
                let edited = s.panel.as_ref().and_then(Panel::message);
                let kept = s.edits.get(&here(), &format!("${message}"));
                s.behind[message] = edited == Some(message) || kept.is_some();
                s.follow();
            }
            // As `ThreadPanel::take_newer`.
            Action::TakeNewer => {
                let now = s.newer().unwrap();
                let panel = s.panel.as_mut().unwrap();
                let message = panel.message().unwrap();
                panel.typed = panel.writing.take_edit(now, "");
                panel.untouched = false;
                s.typed[message] = None;
                s.behind[message] = false;
                s.keep();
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
            Rule::step(
                "putting back a failed save loses nothing",
                "□ (putBack(m, t) ∧ says(m) ≠ ∅ ⇒ kept′(m) ⊇ {t, kept(m)})",
                |_, s: &State, action, after: &State| {
                    let Action::PutBack(id) = *action else {
                        return true;
                    };
                    let place = place();
                    let (_, failed) = s.waiting.at(&place).find(|(of, _)| *of == id).unwrap();
                    let message = edited(failed).unwrap();
                    let event_id = format!("${message}");
                    let now = after.edits.get(&here(), &event_id);
                    let holds = |text: &str| now.is_some_and(|now| now.text.contains(text));
                    let newer = s.edits.get(&here(), &event_id);
                    s.says[message].is_none()
                        || (holds(&failed.text) && newer.is_none_or(|newer| holds(&newer.text)))
                },
            ),
            Rule::always(
                "nothing of a deleted message stays in an open thread",
                "□ (open ∧ says(m) = ∅ ⇒ kept(m) = ∅)",
                |_, s: &State| {
                    s.panel.is_none()
                        || (0..2).all(|message| {
                            let kept = s.edits.get(&here(), &format!("${message}"));
                            s.says[message].is_some() || kept.is_none()
                        })
                },
            ),
            Rule::always(
                "an edit in a thread says when its message was changed elsewhere",
                "□ (editing = m ∧ behind(m) ⇒ hint)",
                |_, s: &State| {
                    let edited = s.panel.as_ref().and_then(Panel::message);
                    edited.is_none_or(|message| !s.behind[message] || s.newer().is_some())
                },
            ),
            Rule::always(
                "an edit in a thread says nothing of a message that is as it was",
                "□ (says(m) = says₀(m) ⇒ ¬hint)",
                |_, s: &State| {
                    (s.newer())
                        .is_none_or(|now| now.text != format!("old {}", number(&now.event_id)))
                },
            ),
            Rule::step(
                "the new text in a thread leaves nothing to save",
                "□ (takeNewer ⇒ composer′ = says(m) ∧ kept′(m) = ∅ ∧ ¬hint′)",
                |_, _, action, after: &State| {
                    if !matches!(action, Action::TakeNewer) {
                        return true;
                    }
                    let edit = after.panel.as_ref().and_then(Panel::edit).unwrap();
                    after.says[number(&edit.event_id)].as_ref() == Some(&edit.text)
                        && after.edits.get(&here(), &edit.event_id).is_none()
                        && after.newer().is_none()
                },
            ),
            Rule::possible(
                "a failed save is put back over something newer",
                "∃◇ (kept(m) ⊇ {t₁, t₂})",
                |_, s: &State| {
                    s.edits
                        .kept
                        .iter()
                        .any(|kept| kept.edit.text.contains('\n'))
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
