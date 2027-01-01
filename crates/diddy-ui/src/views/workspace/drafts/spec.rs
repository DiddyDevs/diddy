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
    edit: Option<ComposerMode>,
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
    /// The room a private quote was put into.
    quoted: Option<usize>,
    /// The quote went out, or with a message the user threw away.
    quote_gone: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Type,
    Edit,
    /// Attach a file.
    Stage,
    Open(usize),
    Send,
    Schedule,
    Answer(usize, bool),
    PutBack(u64),
    Discard(u64),
    /// The direct chat of a "Reply Privately" is there.
    Quote(usize),
}

fn quote() -> diddy_core::PrivateQuote {
    diddy_core::PrivateQuote {
        room_id: "!group:x".into(),
        event_id: "$q".into(),
        sender_id: "@al:x".into(),
        sender: "Al".into(),
        snippet: "hey".into(),
        via: Vec::new(),
    }
}

fn is_private(mode: &ComposerMode) -> bool {
    matches!(mode, ComposerMode::ReplyPrivately(_))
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
        if self.edit.is_none() {
            self.drafts.set(ROOMS[self.open], self.composer.clone());
        }
    }

    /// As `Workspace::restore_draft`.
    fn restore(&mut self) {
        self.edit = None;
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

    /// Whether the quote is with something of `room`.
    fn holds_quote(&self, room: usize) -> bool {
        let draft = if room == self.open {
            Some(&self.composer)
        } else {
            self.drafts.get(ROOMS[room])
        };
        draft.is_some_and(|draft| is_private(&draft.mode()))
            || (self.waiting.at(&place(room))).any(|(_, message)| is_private(&message.mode))
            || (self.requests.iter())
                .any(|request| request.room == room && is_private(&request.written.mode))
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
            edit: None,
            staged: false,
            drafts: Drafts::default(),
            waiting: UnsentMessages::default(),
            requests: Vec::new(),
            typed: Vec::new(),
            gone: Vec::new(),
            changes: 0,
            sends: 0,
            quoted: None,
            quote_gone: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.requests.len())
            .flat_map(|at| [Action::Answer(at, true), Action::Answer(at, false)])
            .collect();
        // While editing, explore outstanding answers and leaving the room.
        if s.edit.is_some() {
            if s.changes < 2 {
                actions.push(Action::Open(1 - s.open));
            }
            return actions;
        }
        if s.composer.is_empty() && !s.staged && s.requests.iter().any(|r| !r.schedule) {
            actions.push(Action::Edit);
        }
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
                // A private reply cannot be scheduled.
                if !s.requests.iter().any(|request| request.schedule)
                    && !is_private(&s.composer.mode())
                {
                    actions.push(Action::Schedule);
                }
            }
        }
        if s.quoted.is_none() {
            actions.extend([Action::Quote(0), Action::Quote(1)]);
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
            Action::Edit => {
                s.edit = Some(ComposerMode::Edit {
                    event_id: "$edit".into(),
                    original: "original".into(),
                    named: Vec::new(),
                });
                s.composer.text = "ask @Al".into();
                s.composer.mentions = vec![("@Al".into(), "@al:x".into())];
            }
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
                let typed = std::mem::take(&mut s.composer);
                // As `Workspace::send_attachments`: files leave a private quote
                // in the composer.
                let mut mode = typed.mode();
                if s.staged && is_private(&mode) {
                    s.composer.reply = typed.reply;
                    mode = ComposerMode::Send;
                }
                let written = Unsent {
                    text: typed.text,
                    mode,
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
                    s.quote_gone |= is_private(&written.mode);
                    // As `Workspace::forget_sent`.
                    if schedule && s.drafts.sent(ROOMS[room], &written.into()) && room == s.open {
                        s.restore();
                    }
                } else if !schedule {
                    // As `Workspace::not_sent`.
                    let open = room == s.open;
                    let mode = s.edit.clone().unwrap_or_else(|| s.composer.mode());
                    if s.drafts.takes(
                        ROOMS[room],
                        &written,
                        open.then_some(&mode),
                        open && s.staged,
                    ) {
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
                    s.quote_gone |= is_private(&message.mode);
                }
            }
            // As `Workspace::quote_in_draft`.
            Action::Quote(room) => {
                s.quoted = Some(room);
                s.sync();
                s.drafts.reply_privately(ROOMS[room], quote());
                if room == s.open {
                    s.restore();
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a failed send waits exactly once during an edit",
                "□ (fail(open) ∧ editing ⇒ edit′ = edit ∧ composer′ = composer ∧ waiting′ = waiting + 1 ∧ draft′ = ∅)",
                |_, s: &State, action, after: &State| {
                    let Action::Answer(at, false) = action else {
                        return true;
                    };
                    let request = &s.requests[*at];
                    if s.edit.is_none() || request.schedule || request.room != s.open {
                        return true;
                    }
                    let here = place(s.open);
                    after.edit == s.edit
                        && after.composer == s.composer
                        && after.drafts.get(ROOMS[s.open]).is_none()
                        && after.waiting.at(&here).count() == s.waiting.at(&here).count() + 1
                },
            ),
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
            Rule::always(
                "a private quote stays with its room",
                "□ (quoted(r) ⇒ gone(q) ∨ holds(r, q))",
                |_, s: &State| {
                    s.quoted
                        .is_none_or(|room| s.quote_gone || s.holds_quote(room))
                },
            ),
            Rule::step(
                "a quote keeps what was typed",
                "□ (quote(r) ⇒ composer′.text = composer.text)",
                |_, s: &State, action, after: &State| {
                    !matches!(action, Action::Quote(_))
                        || (after.composer.text == s.composer.text
                            && after.composer.mentions == s.composer.mentions)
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

// Start with a schedule in flight so mention choices do not multiply all
// the states of the send, retry and attachment model.
struct ScheduledMention;

#[derive(Clone, Debug)]
enum MentionAction {
    Retarget,
    Switch,
    Complete,
}

impl Model for ScheduledMention {
    type State = State;
    type Action = MentionAction;

    fn start(&self) -> State {
        let mut s = Composer.start();
        let written = Unsent {
            text: "hello @Al".into(),
            mentions: vec![diddy_core::Mention {
                label: "@Al".into(),
                target: "@al:x".into(),
            }],
            ..Unsent::default()
        };
        s.composer = written.clone().into();
        s.sync();
        s.requests.push(Request {
            room: 0,
            written,
            schedule: true,
        });
        s
    }

    fn actions(&self, s: &State) -> Vec<MentionAction> {
        if s.requests.is_empty() {
            return vec![];
        }
        let mut actions = vec![MentionAction::Complete];
        if s.open == 0 && s.composer.mentions[0].1 == "@al:x" {
            actions.push(MentionAction::Retarget);
        }
        if s.changes < 2 {
            actions.push(MentionAction::Switch);
        }
        actions
    }

    fn must_happen(&self, action: &MentionAction) -> bool {
        matches!(action, MentionAction::Complete)
    }

    fn apply(&self, s: &mut State, action: &MentionAction) {
        match action {
            MentionAction::Retarget => s.composer.mentions[0].1 = "@al:y".into(),
            MentionAction::Switch => Composer.apply(s, &Action::Open(1 - s.open)),
            MentionAction::Complete => Composer.apply(s, &Action::Answer(0, true)),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::step(
            "scheduling preserves a changed mention",
            "□ (complete ⇒ draft′(r) = (if target(r) = scheduled.target then ∅ else draft(r)))",
            |_, s: &State, action, after: &State| {
                if !matches!(action, MentionAction::Complete) {
                    return true;
                }
                let current = if s.open == 0 {
                    Some(&s.composer)
                } else {
                    s.drafts.get(ROOMS[0])
                };
                let expected = current.filter(|draft| draft.mentions[0].1 == "@al:y");
                after.drafts.get(ROOMS[0]) == expected
                    && (s.open != 0 || after.composer == expected.cloned().unwrap_or_default())
            },
        )]
    }
}

#[test]
fn scheduled_mention_in_open_and_saved_drafts() {
    check(&ScheduledMention);
}

#[test]
fn late_failure_after_returning_to_an_edit_waits_once() {
    use Action::*;
    let mut s = Composer.start();
    for action in [Type, Send, Open(1), Open(0), Edit] {
        Composer.apply(&mut s, &action);
    }
    let edit = s.edit.clone();
    let composer = s.composer.clone();
    Composer.apply(&mut s, &Answer(0, false));
    assert_eq!(s.edit, edit);
    assert_eq!(s.composer, composer);
    assert!(s.drafts.get(ROOMS[0]).is_none());
    let here = place(0);
    let id = s.waiting.at(&here).next().unwrap().0;
    assert_eq!(s.waiting.take(id).unwrap().text, WORDS[0]);
    assert!(s.waiting.take(id).is_none());
    assert_eq!(s.waiting.at(&here).count(), 0);
}

#[test]
fn editing_elsewhere_does_not_block_recovery_in_the_original_room() {
    use Action::*;
    let mut s = Composer.start();
    for action in [Type, Send, Open(1), Edit, Answer(0, false)] {
        Composer.apply(&mut s, &action);
    }
    assert!(s.edit.is_some());
    assert_eq!(s.drafts.get(ROOMS[0]).unwrap().text, WORDS[0]);
    assert_eq!(s.waiting.at(&place(0)).count(), 0);
}

struct Persistence;

#[derive(Clone, Copy, Debug)]
enum FileAction {
    Edit(usize),
    Restart,
}

impl Model for Persistence {
    type State = Drafts;
    type Action = FileAction;

    fn start(&self) -> Drafts {
        Drafts::default()
    }

    fn actions(&self, drafts: &Drafts) -> Vec<FileAction> {
        let mut actions = Vec::new();
        for (i, room) in ROOMS.iter().enumerate() {
            if drafts.get(room).is_none_or(|draft| draft.text == WORDS[0]) {
                actions.push(FileAction::Edit(i));
            }
        }
        if drafts.is_dirty() {
            actions.push(FileAction::Restart);
        }
        actions
    }

    fn must_happen(&self, _: &FileAction) -> bool {
        false
    }

    fn apply(&self, drafts: &mut Drafts, action: &FileAction) {
        match *action {
            FileAction::Edit(i) => {
                let text = WORDS[usize::from(drafts.get(ROOMS[i]).is_some())];
                drafts.set(
                    ROOMS[i],
                    Draft {
                        text: text.into(),
                        ..Draft::default()
                    },
                );
            }
            FileAction::Restart => {
                let json = drafts.take_json().unwrap();
                *drafts = Drafts::from_file(serde_json::from_str(&json).unwrap());
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::step(
            "a restart preserves draft eviction order",
            "□ (restart ⇒ oldestFirst′ = oldestFirst)",
            |_, before: &Drafts, action, after: &Drafts| {
                let oldest_first = |drafts: &Drafts| {
                    let mut rooms: Vec<_> = ROOMS
                        .into_iter()
                        .filter(|room| drafts.get(room).is_some())
                        .collect();
                    rooms.sort_by_key(|room| drafts.map[*room].0);
                    rooms
                };
                !matches!(action, FileAction::Restart)
                    || oldest_first(before) == oldest_first(after)
            },
        )]
    }
}

#[test]
fn draft_eviction_order_survives_restarts() {
    check(&Persistence);
}
