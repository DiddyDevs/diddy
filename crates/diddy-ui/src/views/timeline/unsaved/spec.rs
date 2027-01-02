//! Two messages of a room are edited while the user goes to another room and back, saves are
//! answered, and a message is changed or deleted elsewhere, in every order: no text is lost, and
//! none comes back once it was saved or cancelled.

use diddy_core::{EventContent, EventItem, ItemKind};
use diddy_spec::{Model, Rule, check};

use super::*;
use crate::message_model::tests::event;
use crate::unsaved_edit_model::UnsavedEdits;

/// Both messages are in the first one.
const ROOMS: [&str; 2] = ["!a:x", "!b:x"];

struct Rooms;

/// As `InlineEdit`.
#[derive(Clone, Debug)]
struct Editor {
    edit: UnsavedEdit,
    message: usize,
    field: u8,
    revision: u8,
    returned: Option<u8>,
    saving: bool,
}

impl Editor {
    fn submission(&self) -> Submission<u8> {
        Submission {
            field: self.field,
            revision: self.revision.into(),
        }
    }
}

/// Without an answer yet.
#[derive(Clone, Debug)]
struct Save {
    message: usize,
    sent: UnsavedEdit,
    submitted: Submission<u8>,
    /// The edit it is from is over: one that was begun since knows nothing of it.
    left_over: bool,
}

#[derive(Clone, Debug)]
struct State {
    edits: UnsavedEdits,
    open: usize,
    editor: Option<Editor>,
    saves: Vec<Save>,
    /// What each message says; `None` once it is deleted.
    says: [Option<String>; 2],
    /// What the user typed last for each message and neither saved nor cancelled.
    typed: [Option<String>; 2],
    /// The message whose editor was open when its room was left.
    left: Option<usize>,
    /// What each message said when its edit began, or what the user took over since.
    began: [Option<String>; 2],
    /// Whether it says something by now that does not come from that edit.
    behind: [bool; 2],
    fields: u8,
    texts: u8,
    submits: u8,
    visits: u8,
    elsewhere: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open(usize),
    Edit(usize),
    Type,
    Cancel,
    Save,
    /// Goes on with the text the message got elsewhere.
    TakeNewer,
    Answer(usize, bool),
    /// Another device changes or deletes the message.
    ChangeElsewhere(usize),
    Delete(usize),
}

fn place(room: usize) -> EditPlace {
    EditPlace::room(ROOMS[room])
}

fn id(message: usize) -> String {
    format!("${message}")
}

impl State {
    /// The message as it is in the timeline.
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

    /// As `TimelineView::keep_edit`.
    fn keep(&mut self) {
        if let Some(editor) = &self.editor {
            self.edits.keep(&place(self.open), editor.edit.clone());
        }
    }

    /// As `TimelineView::open_editor`.
    fn open_editor(&mut self, message: usize, edit: UnsavedEdit) {
        self.fields += 1;
        self.editor = Some(Editor {
            edit,
            message,
            field: self.fields,
            revision: 0,
            returned: None,
            saving: false,
        });
    }

    /// As `TimelineView::cancel_edit`.
    fn close(&mut self) {
        if let Some(editor) = self.editor.take() {
            self.edits.forget(&place(self.open), &editor.edit.event_id);
        }
    }

    /// As `TimelineView::follow_edited`.
    fn follow(&mut self) {
        self.follow_open();
        if self.open == 0 {
            let events = [0, 1].map(|message| self.event(message));
            let find = |id: &str| events.iter().find(|e| e.event_id.as_deref() == Some(id));
            let gone = self.edits.gone(ROOMS[0], find, None);
            self.edits.forget_gone(ROOMS[0], &gone);
        }
    }

    /// As `TimelineView::follow_open_edit`.
    fn follow_open(&mut self) {
        let Some(editor) = &self.editor else {
            return;
        };
        let untouched = !editor.saving && editor.returned == Some(editor.revision);
        let event = self.event(editor.message);
        let Some(now) = editor.edit.clone().follow(&event, None, untouched) else {
            self.close();
            return;
        };
        if let Some(editor) = &mut self.editor {
            editor.edit = now;
        }
    }

    /// As `TimelineView::edit_saved`.
    fn saved(&mut self, message: usize, sent: &UnsavedEdit, completion: Completion) {
        let at = place(0);
        let ended = self.edits.saved(&at, sent);
        let kept = self.edits.get(&at, &sent.event_id).is_some();
        let Some(editor) = self.editor.as_mut().filter(|e| e.message == message) else {
            return;
        };
        match after_save(completion, ended, kept) {
            Completion::Close => self.close(),
            Completion::Keep => {
                editor.edit.original = sent.text.clone();
                editor.saving &= completion == Completion::Ignore;
                self.keep();
            }
            Completion::Ignore | Completion::ShowError => {}
        }
    }

    /// As `TimelineView::edit_not_saved`.
    fn not_saved(&mut self, message: usize, completion: Completion) {
        let editor = self.editor.as_mut().filter(|e| e.message == message);
        if let Some(editor) = editor
            && !(completion == Completion::Ignore && editor.saving)
        {
            editor.saving = false;
            self.follow();
        }
    }

    /// What the editor says the message was changed to, as `TimelineView::newer_text`.
    fn newer(&self) -> Option<UnsavedEdit> {
        let editor = self.editor.as_ref().filter(|editor| !editor.saving)?;
        editor.edit.newer(&self.event(editor.message))
    }

    /// An edit of `message` begins with what it says.
    fn begins(&mut self, message: usize) {
        self.began[message] = self.says[message].clone();
        self.behind[message] = false;
        for save in &mut self.saves {
            save.left_over |= save.message == message;
        }
    }

    fn kept(&self, room: usize, message: usize) -> Option<&str> {
        let edit = self.edits.get(&place(room), &id(message))?;
        Some(&edit.text)
    }
}

impl Model for Rooms {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            edits: UnsavedEdits::default(),
            open: 0,
            editor: None,
            saves: Vec::new(),
            says: [0, 1].map(|message| Some(format!("old {message}"))),
            typed: [None, None],
            left: None,
            began: [None, None],
            behind: [false; 2],
            fields: 0,
            texts: 0,
            submits: 0,
            visits: 0,
            elsewhere: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.saves.len())
            .flat_map(|at| [Action::Answer(at, true), Action::Answer(at, false)])
            .collect();
        if s.visits < 3 {
            actions.push(Action::Open(1 - s.open));
        }
        let edited = s.editor.as_ref().map(|editor| editor.message);
        for (message, says) in s.says.iter().enumerate() {
            let there = says.is_some();
            if there && s.open == 0 && edited != Some(message) && s.fields < 4 {
                actions.push(Action::Edit(message));
            }
            // Once is enough, or there would be too many states.
            if there && !s.elsewhere {
                actions.extend([Action::ChangeElsewhere(message), Action::Delete(message)]);
            }
        }
        if let Some(editor) = &s.editor {
            actions.push(Action::Cancel);
            if s.texts < 2 {
                actions.push(Action::Type);
            }
            if s.newer().is_some() {
                actions.push(Action::TakeNewer);
            }
            if !editor.saving && s.typed[editor.message].is_some() && s.submits < 2 {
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
            // As `TimelineView::sync_room`.
            Action::Open(room) => {
                s.visits += 1;
                s.keep();
                let edited = s.editor.take().map(|editor| editor.message);
                if s.open == 0 {
                    s.left = edited.filter(|&message| s.typed[message].is_some());
                }
                s.open = room;
                if let Some(edit) = s.edits.open(&place(room)).cloned() {
                    s.open_editor(usize::from(edit.event_id == id(1)), edit);
                }
                if let Some(editor) = &mut s.editor {
                    editor.returned = Some(editor.revision);
                }
                // The messages arrive.
                s.follow();
            }
            // As `TimelineView::begin_edit`.
            Action::Edit(message) => {
                s.keep();
                s.editor = None;
                if s.kept(0, message).is_none() {
                    s.begins(message);
                }
                let now = UnsavedEdit::of(&s.event(message)).unwrap();
                let edit = s.edits.begin(&place(s.open), now);
                s.open_editor(message, edit);
            }
            Action::Type => {
                let editor = s.editor.as_mut().unwrap();
                editor.edit.text = format!("new {} {}", editor.message, s.texts);
                editor.revision += 1;
                s.typed[editor.message] = Some(editor.edit.text.clone());
                s.texts += 1;
                s.keep();
            }
            Action::Cancel => {
                let message = s.editor.as_ref().unwrap().message;
                s.typed[message] = None;
                s.close();
            }
            // As `TimelineView::take_newer`.
            Action::TakeNewer => {
                let now = s.newer().unwrap();
                let editor = s.editor.as_mut().unwrap();
                editor.edit = now;
                editor.revision += 1;
                let message = editor.message;
                s.typed[message] = None;
                s.begins(message);
                s.keep();
            }
            Action::Save => {
                s.submits += 1;
                let editor = s.editor.as_mut().unwrap();
                editor.saving = true;
                editor.edit.saving(editor.edit.text.clone());
                let save = Save {
                    message: editor.message,
                    sent: editor.edit.clone(),
                    submitted: editor.submission(),
                    left_over: false,
                };
                s.saves.push(save);
                s.keep();
            }
            Action::Answer(at, saved) => {
                let Save {
                    message,
                    sent,
                    submitted,
                    left_over,
                } = s.saves.remove(at);
                let completion = match &s.editor {
                    Some(editor) => submitted.complete(editor.submission(), saved),
                    None => Completion::Ignore,
                };
                if saved {
                    if s.says[message].is_some() {
                        s.says[message] = Some(sent.text.clone());
                        s.behind[message] = false;
                        if left_over {
                            s.behind[message] = s.says[message] != s.began[message];
                        }
                    }
                    if s.typed[message].as_ref() == Some(&sent.text) {
                        s.typed[message] = None;
                    }
                    s.saved(message, &sent, completion);
                } else {
                    s.not_saved(message, completion);
                }
            }
            Action::ChangeElsewhere(message) => {
                s.elsewhere = true;
                s.says[message] = Some("elsewhere".into());
                s.behind[message] = true;
                s.follow();
            }
            Action::Delete(message) => {
                s.elsewhere = true;
                s.says[message] = None;
                s.typed[message] = None;
                s.follow();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "nothing typed into a message is lost",
                "□ (typed(m) = t ⇒ kept(a, m) = t)",
                |_, s: &State| {
                    (s.typed.iter().enumerate()).all(|(message, typed)| {
                        typed.is_none() || s.kept(0, message) == typed.as_deref()
                    })
                },
            ),
            Rule::always(
                "what was saved or cancelled does not come back",
                "□ (kept(a, m) = t ∧ says(m) ≠ ∅ ⇒ typed(m) = t)",
                |_, s: &State| {
                    (s.typed.iter().enumerate()).all(|(message, typed)| {
                        let kept = s.kept(0, message);
                        kept.is_none() || s.says[message].is_none() || kept == typed.as_deref()
                    })
                },
            ),
            Rule::always(
                "an edit stays with its message and its room",
                "□ (kept(b, m) = ∅ ∧ (editor ≠ ∅ ⇒ open = a))",
                |_, s: &State| {
                    (0..2).all(|message| s.kept(1, message).is_none())
                        && (s.editor.as_ref())
                            .is_none_or(|e| s.open == 0 && e.edit.event_id == id(e.message))
                },
            ),
            Rule::step(
                "a room opens with the editor it was left with",
                "□ (open(a) ⇒ editor′ = (if typed(left) = t then (left, t) else ∅)) ∧ (open(b) ⇒ editor′ = ∅)",
                |_, s: &State, action, after: &State| {
                    let Action::Open(room) = *action else {
                        return true;
                    };
                    let left = s.left.filter(|_| room == 0).and_then(|message| {
                        let typed = s.typed[message].as_deref()?;
                        Some((message, typed))
                    });
                    let editor = after.editor.as_ref();
                    editor.map(|editor| (editor.message, editor.edit.text.as_str())) == left
                },
            ),
            Rule::always(
                "an editor does not outlive its message",
                "□ (editor = m ⇒ says(m) ≠ ∅)",
                |_, s: &State| {
                    (s.editor.as_ref()).is_none_or(|editor| s.says[editor.message].is_some())
                },
            ),
            Rule::always(
                "nothing of a deleted message stays once its room is open",
                "□ (open = a ∧ says(m) = ∅ ⇒ kept(a, m) = ∅)",
                |_, s: &State| {
                    s.open != 0 || (0..2).all(|m| s.says[m].is_some() || s.kept(0, m).is_none())
                },
            ),
            Rule::always(
                "an edit that came back starts from what the message says",
                "□ (returned ∧ ¬typed since ∧ ¬saving ⇒ original = says)",
                |_, s: &State| {
                    (s.editor.as_ref()).is_none_or(|editor| {
                        editor.saving
                            || editor.returned != Some(editor.revision)
                            || s.says[editor.message].as_ref() == Some(&editor.edit.original)
                    })
                },
            ),
            Rule::always(
                "an editor says when its message was changed by something else",
                "□ (editor = m ∧ ¬saving ⇒ (hint ⇔ behind(m)))",
                |_, s: &State| {
                    (s.editor.as_ref()).is_none_or(|editor| {
                        editor.saving || s.newer().is_some() == s.behind[editor.message]
                    })
                },
            ),
            Rule::step(
                "the new text leaves nothing to save",
                "□ (takeNewer ⇒ text′ = says(m) ∧ kept′(m) = ∅ ∧ ¬hint′)",
                |_, _, action, after: &State| {
                    if !matches!(action, Action::TakeNewer) {
                        return true;
                    }
                    let editor = after.editor.as_ref().unwrap();
                    after.says[editor.message].as_ref() == Some(&editor.edit.text)
                        && after.kept(0, editor.message).is_none()
                        && after.newer().is_none()
                },
            ),
            Rule::possible(
                "a save fails after its room was left, and the edit is there",
                "∃◇ (open = b ∧ submits = 1 ∧ saves = ∅ ∧ kept(a, m) ≠ ∅)",
                |_, s: &State| {
                    s.open == 1 && s.submits == 1 && s.saves.is_empty() && s.kept(0, 0).is_some()
                },
            ),
        ]
    }
}

#[test]
fn an_unsaved_edit_waits_in_its_room() {
    check(&Rooms);
}
