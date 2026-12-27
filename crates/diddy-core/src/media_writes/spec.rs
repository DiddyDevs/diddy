//! A picture is shown as soon as its bytes are there and is not downloaded a second time, in every
//! order in which pictures are asked for and arrive, files are written or cannot be, and the
//! session ends and its store is deleted.

use diddy_spec::{Model, Rule, check};
use matrix_sdk::media::MediaFormat;
use matrix_sdk::ruma::events::room::MediaSource;

use super::*;

/// The bytes of each file, and how many may wait.
const SIZES: [usize; 3] = [1, 1, 2];
const LIMIT: usize = 2;
/// How often a picture is asked for, and a file cannot be written.
const ASKS: usize = 3;
const FAILURES: u8 = 1;

struct Pictures;

/// Where a view is with its picture.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// It did not wait to be written; now the store is asked. `kept` if it was handed over before
    /// and nothing went wrong with it since.
    Looking {
        kept: bool,
    },
    Loading,
    /// Downloaded, but too much waits to be written.
    Waiting,
    /// With the file these bytes are from.
    Shown(usize),
}

#[derive(Clone, Debug)]
struct View {
    file: usize,
    stage: Stage,
}

#[derive(Clone, Debug)]
struct State {
    writes: Writes,
    /// What each writer is at.
    writers: Vec<usize>,
    /// What is on the disk.
    store: [bool; 3],
    /// Handed over in this session, and not failed to be written.
    kept: [bool; 3],
    views: Vec<View>,
    failures: u8,
    closed: bool,
    deleted: bool,
}

#[derive(Clone, Debug)]
enum Action {
    /// A view asks for the picture.
    Ask(usize),
    /// The store answers it.
    Look(usize),
    Arrive(usize),
    /// There is room for the file of this view.
    Retry(usize),
    Written(usize),
    /// The file could not be written.
    Fail(usize),
    /// Signing out, changing the account, or clearing the cache.
    Close,
    /// The files of the store are deleted.
    Delete,
}

/// Each byte of a file is its number.
fn file(number: usize) -> File {
    let request = MediaRequestParameters {
        source: MediaSource::Plain(format!("mxc://example.org/{number}").into()),
        format: MediaFormat::File,
    };
    File::new(&request, Arc::new(vec![number as u8; SIZES[number]]))
}

fn number(bytes: &[u8]) -> usize {
    bytes[0].into()
}

impl State {
    fn waiting(&self) -> usize {
        let files = self.writes.files.iter();
        files.map(|file| file.bytes.len()).sum()
    }

    /// As `MediaStore::keep` does it.
    fn keep(&mut self, view: usize) {
        let number = self.views[view].file;
        let offer = self.writes.offer(&file(number));
        if offer == Offer::Write {
            self.writers.push(number);
        }
        if matches!(offer, Offer::Write | Offer::Queued) {
            self.kept[number] = true;
        }
        self.views[view].stage = match offer {
            Offer::Full => Stage::Waiting,
            _ => Stage::Shown(number),
        };
    }

    /// As `MediaStore::write` goes on after each file.
    fn go_on(&mut self) {
        if let Some(next) = self.writes.written() {
            self.writers.push(number(&next.bytes));
        }
    }

    /// `file` cannot be expected in the store any more.
    fn lose(&mut self, file: usize) {
        self.kept[file] = false;
        for view in &mut self.views {
            if view.file == file
                && let Stage::Looking { kept } = &mut view.stage
            {
                *kept = false;
            }
        }
    }
}

impl Model for Pictures {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            writes: Writes::new(LIMIT),
            writers: Vec::new(),
            store: [false; 3],
            kept: [false; 3],
            views: Vec::new(),
            failures: 0,
            closed: false,
            deleted: false,
        }
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if !state.closed {
            actions.push(Action::Close);
            if state.views.len() < ASKS {
                actions.extend((0..SIZES.len()).map(Action::Ask));
            }
        }
        for (i, view) in state.views.iter().enumerate() {
            match view.stage {
                Stage::Looking { .. } => actions.push(Action::Look(i)),
                Stage::Loading => actions.push(Action::Arrive(i)),
                Stage::Waiting if state.writes.has_room(&file(view.file)) => {
                    actions.push(Action::Retry(i));
                }
                Stage::Waiting | Stage::Shown(_) => {}
            }
        }
        for writer in 0..state.writers.len() {
            actions.push(Action::Written(writer));
            if state.failures < FAILURES {
                actions.push(Action::Fail(writer));
            }
        }
        if state.closed && !state.deleted && state.writes.is_idle() {
            actions.push(Action::Delete);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Ask(_) | Action::Fail(_) | Action::Close)
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::Ask(number) => {
                // As `MediaStore::get` does it.
                let stage = match state.writes.find(&file(number).request) {
                    Some(bytes) => Stage::Shown(self::number(&bytes)),
                    None => Stage::Looking {
                        kept: state.kept[number],
                    },
                };
                state.views.push(View {
                    file: number,
                    stage,
                });
            }
            Action::Look(i) => {
                let file = state.views[i].file;
                state.views[i].stage = if state.store[file] {
                    Stage::Shown(file)
                } else {
                    Stage::Loading
                };
            }
            Action::Arrive(i) | Action::Retry(i) => state.keep(i),
            Action::Written(writer) => {
                let file = state.writers.remove(writer);
                state.store[file] = true;
                state.go_on();
            }
            Action::Fail(writer) => {
                state.failures += 1;
                let file = state.writers.remove(writer);
                state.lose(file);
                state.go_on();
            }
            Action::Close => {
                state.closed = true;
                state.writes.close();
                (0..SIZES.len()).for_each(|file| state.lose(file));
            }
            Action::Delete => {
                state.deleted = true;
                state.store = [false; 3];
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a picture is shown as soon as its bytes are there",
                "□ (arrive(v) ∧ |waiting| + |v.file| ≤ LIMIT ⇒ v′ shown)",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::Arrive(i) => {
                        before.waiting() + SIZES[before.views[i].file] > LIMIT
                            || matches!(after.views[i].stage, Stage::Shown(_))
                    }
                    _ => true,
                },
            ),
            Rule::settled(
                "every picture is shown in the end",
                "◇□ (∀ v ∈ views: v shown)",
                |_, s: &State| {
                    let mut views = s.views.iter();
                    views.all(|view| matches!(view.stage, Stage::Shown(_)))
                },
            ),
            Rule::always(
                "nobody gets the bytes of another file",
                "□ (v shown with f ⇒ f = v.file)",
                |_, s: &State| {
                    let mut views = s.views.iter();
                    views.all(|view| match view.stage {
                        Stage::Shown(file) => file == view.file,
                        _ => true,
                    })
                },
            ),
            Rule::step(
                "what was downloaded once is not downloaded again",
                "□ (look(v) ∧ v.kept ⇒ v′ shown)",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::Look(i) => {
                        before.views[i].stage != Stage::Looking { kept: true }
                            || matches!(after.views[i].stage, Stage::Shown(_))
                    }
                    _ => true,
                },
            ),
            Rule::settled(
                "what was downloaded is there after a restart",
                "◇□ (f ∈ kept ⇒ f ∈ store)",
                |_, s: &State| (0..SIZES.len()).all(|file| !s.kept[file] || s.store[file]),
            ),
            Rule::always(
                "one file is written at a time, as long as any waits",
                "□ (writers = ⟨first(waiting)⟩)",
                |_, s: &State| {
                    let first = s.writes.files.front();
                    let first: Vec<_> = first.iter().map(|file| number(&file.bytes)).collect();
                    s.writers == first
                },
            ),
            Rule::always(
                "no file waits twice",
                "□ (∀ f: |{w ∈ waiting : w = f}| ≤ 1)",
                |_, s: &State| {
                    (0..SIZES.len()).all(|file| {
                        let files = s.writes.files.iter();
                        files.filter(|w| number(&w.bytes) == file).count() <= 1
                    })
                },
            ),
            Rule::always(
                "what waits stays within the limit",
                "□ |waiting| ≤ LIMIT",
                |_, s: &State| s.waiting() <= LIMIT,
            ),
            Rule::step(
                "signing out waits for one file at most",
                "□ (close ⇒ |files′| ≤ 1)",
                |_, _: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Close) || after.writes.files.len() <= 1
                },
            ),
            Rule::settled(
                "signing out comes to its end",
                "◇□ (closed ⇒ deleted)",
                |_, s: &State| !s.closed || s.deleted,
            ),
            Rule::always(
                "nothing is written once the store is deleted",
                "□ (deleted ⇒ writers = ∅ ∧ store = ∅)",
                |_, s: &State| !s.deleted || (s.writers.is_empty() && s.store == [false; 3]),
            ),
            Rule::possible(
                "too much waits to be written",
                "∃◇ (∃ v ∈ views: v waits)",
                |_, s: &State| s.views.iter().any(|view| view.stage == Stage::Waiting),
            ),
        ]
    }
}

#[test]
fn pictures_do_not_wait_for_the_disk() {
    check(&Pictures);
}
