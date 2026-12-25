//! Files stay in the room they were attached in, in every order in which the
//! user changes rooms, attaches, sends and gets an answer from the file dialog.

use diddy_spec::{Model, Rule, check};

use super::*;

const ROOMS: [&str; 2] = ["!a:x", "!b:x"];
/// So many files are attached that each has a name of its own.
const FILES: usize = 3;

struct Rooms;

#[derive(Clone, Debug)]
struct State {
    /// `None` is a page without a room.
    open: Option<usize>,
    /// The files above the composer.
    staged: Vec<PathBuf>,
    others: RoomFiles<PathBuf>,
    /// The rooms in which a file dialog was opened that is still there, with
    /// the file that will be picked in it.
    dialogs: Vec<(usize, PathBuf)>,
    /// Where each file was attached, or its dialog opened.
    attached: Vec<usize>,
    /// The files that went out, and the room they went to.
    sent: Vec<(usize, PathBuf)>,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open(Option<usize>),
    /// Paste or drop a file.
    Attach,
    OpenDialog,
    Pick(usize),
    Send,
}

fn file(n: usize) -> PathBuf {
    PathBuf::from(format!("{n}.png"))
}

impl State {
    fn new_file(&mut self, room: usize) -> PathBuf {
        self.attached.push(room);
        file(self.attached.len() - 1)
    }

    /// Whether `file` is above the composer of `room`, or will be once that is
    /// open or the dialog answered.
    fn waits(&self, room: usize, file: &PathBuf) -> bool {
        let waiting = self.others.clone().enter(ROOMS[room]);
        (self.open == Some(room) && self.staged.contains(file))
            || waiting.files.contains(file)
            || waiting.picked.contains(file)
            || self.dialogs.contains(&(room, file.clone()))
    }
}

impl Model for Rooms {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            open: Some(0),
            staged: Vec::new(),
            others: RoomFiles::default(),
            dialogs: Vec::new(),
            attached: Vec::new(),
            sent: Vec::new(),
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.dialogs.len()).map(Action::Pick).collect();
        if s.changes < 4 {
            actions.extend(
                [None, Some(0), Some(1)]
                    .into_iter()
                    .filter(|room| *room != s.open)
                    .map(Action::Open),
            );
        }
        if s.open.is_some() {
            if s.attached.len() < FILES {
                actions.extend([Action::Attach, Action::OpenDialog]);
            }
            if !s.staged.is_empty() {
                actions.push(Action::Send);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Pick(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            // As `Attachments::change_room`.
            Action::Open(room) => {
                s.changes += 1;
                let staged = std::mem::take(&mut s.staged);
                if let Some(left) = s.open {
                    s.others.leave(ROOMS[left], staged, 0);
                }
                s.open = room;
                if let Some(room) = room {
                    let waiting = s.others.enter(ROOMS[room]);
                    s.staged = waiting.files;
                    s.staged.extend(waiting.picked);
                }
            }
            Action::Attach => {
                if let Some(room) = s.open {
                    let file = s.new_file(room);
                    s.staged.push(file);
                }
            }
            Action::OpenDialog => {
                if let Some(room) = s.open {
                    let file = s.new_file(room);
                    s.dialogs.push((room, file));
                }
            }
            Action::Pick(at) => {
                let (room, file) = s.dialogs.remove(at);
                let open = s.open.map(|room| ROOMS[room]);
                let now = s.others.picked(Some(ROOMS[room]), open, vec![file]);
                s.staged.extend(now);
            }
            Action::Send => {
                if let Some(room) = s.open {
                    let staged = std::mem::take(&mut s.staged);
                    s.sent.extend(staged.into_iter().map(|file| (room, file)));
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "no file is lost",
                "□ (attached(f, r) ⇒ waits(r, f) ∨ sent(f))",
                |_, s: &State| {
                    s.attached.iter().enumerate().all(|(n, &room)| {
                        s.waits(room, &file(n)) || s.sent.iter().any(|(_, sent)| *sent == file(n))
                    })
                },
            ),
            Rule::always(
                "a file stays in the room it was attached in",
                "□ (waits(r, f) ∨ sent(r, f) ⇒ attached(f, r))",
                |_, s: &State| {
                    s.attached.iter().enumerate().all(|(n, &room)| {
                        !s.waits(1 - room, &file(n)) && !s.sent.contains(&(1 - room, file(n)))
                    })
                },
            ),
            Rule::always("a file is there once", "□ (#f ≤ 1)", |_, s: &State| {
                let mut all: Vec<_> = s
                    .staged
                    .iter()
                    .chain(s.sent.iter().map(|(_, f)| f))
                    .collect();
                let len = all.len();
                all.sort();
                all.dedup();
                all.len() == len
            }),
            Rule::possible(
                "files of both rooms wait",
                "∃◇ (waiting(a) ≠ ∅ ∧ waiting(b) ≠ ∅)",
                |_, s: &State| s.others.rooms.len() == 2,
            ),
        ]
    }
}

#[test]
fn files_stay_in_their_room_in_every_order() {
    check(&Rooms);
}
