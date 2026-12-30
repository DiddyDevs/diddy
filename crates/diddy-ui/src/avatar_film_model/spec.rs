//! When a profile picture whose server sends still thumbnails starts to move, in every order in
//! which its row can scroll, sheets can open and close, the app can be left and downloads can end.

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::film_model::plays;

const END_MS: u64 = 2 * DWELL_MS;
const STEP_MS: u64 = DWELL_MS / 2;

/// One row of a list, which `animations.rs` draws.
struct Row;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Film {
    Unknown,
    Loading,
    Moves,
}

#[derive(Clone, Debug)]
struct State {
    now: u64,
    dwell: Dwell<()>,
    held: Held<()>,
    film: Film,
    on_screen: bool,
    sheets: u8,
    in_app: bool,
    /// The view was asked to draw.
    dirty: bool,
    /// When the view asked to be drawn again.
    wake: Option<u64>,
    /// When the original was asked for.
    asked: Option<u64>,
    /// A download failed.
    failed: bool,
    asked_again: bool,
    /// The last draw set a timer.
    set_timer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Draw,
    Wake,
    Tick,
    ScrollAway,
    ScrollBack,
    OpenSheet,
    CloseSheet,
    LeaveApp,
    Return,
    Loaded,
    Failed,
    Evict,
}

impl State {
    /// Whether the user has it before their eyes, said without the code under test.
    fn seen(&self) -> bool {
        self.on_screen && self.in_app && self.sheets == 0
    }

    fn may_play(&self) -> bool {
        plays(false, self.in_app, self.sheets > 0)
    }

    /// As `animations::original` does.
    fn draw(&mut self) {
        self.dirty = false;
        self.set_timer = false;
        if !self.on_screen {
            return;
        }
        if self.sheets > 0 {
            self.held.hold(());
        }
        if !self.may_play() {
            return;
        }
        match self.film {
            Film::Unknown => match self.dwell.drawn(&(), self.now) {
                Ask::In(wait) => self.wake_in(wait),
                Ask::Now => {
                    self.film = Film::Loading;
                    self.asked = Some(self.now);
                    self.asked_again = self.failed;
                }
            },
            Film::Loading => {}
            Film::Moves => self.wake_in(STEP_MS),
        }
    }

    /// As `animations::wake_view`: the sooner of two.
    fn wake_in(&mut self, wait: u64) {
        let at = self.now + wait;
        self.wake = Some(self.wake.map_or(at, |pending| pending.min(at)));
        self.set_timer = true;
    }
}

impl Model for Row {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            now: 0,
            dwell: Dwell::default(),
            held: Held::default(),
            film: Film::Unknown,
            on_screen: true,
            sheets: 0,
            in_app: true,
            dirty: true,
            wake: None,
            asked: None,
            failed: false,
            asked_again: false,
            set_timer: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        // What is drawn is drawn before anything else happens.
        if s.dirty {
            return vec![Action::Draw];
        }
        let mut actions = Vec::new();
        let mut add = |when: bool, action| {
            if when {
                actions.push(action);
            }
        };
        let time = s.now < END_MS;
        add(s.wake.is_some_and(|at| at <= s.now), Action::Wake);
        add(time, Action::Tick);
        add(time && s.on_screen, Action::ScrollAway);
        add(time && !s.on_screen, Action::ScrollBack);
        add(time && s.sheets < 2, Action::OpenSheet);
        add(s.sheets > 0, Action::CloseSheet);
        add(time && s.in_app, Action::LeaveApp);
        add(!s.in_app, Action::Return);
        add(s.film == Film::Loading, Action::Loaded);
        add(s.film == Film::Loading && !s.failed, Action::Failed);
        add(time && s.film == Film::Moves && !s.on_screen, Action::Evict);
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        use Action::*;
        matches!(action, Draw | Wake | Tick | Loaded)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Draw => s.draw(),
            Action::Wake => {
                s.wake = None;
                // The clock of the search ends; the film would not.
                s.dirty = s.in_app && s.now < END_MS;
            }
            Action::Tick => s.now += STEP_MS,
            Action::ScrollAway => {
                s.on_screen = false;
                s.dirty = true;
            }
            Action::ScrollBack => {
                s.on_screen = true;
                s.dirty = true;
            }
            Action::OpenSheet => s.sheets += 1,
            Action::CloseSheet => {
                s.sheets -= 1;
                s.dirty = s.held.release().next().is_some();
            }
            Action::LeaveApp => s.in_app = false,
            // GPUI draws a window that becomes active again.
            Action::Return => {
                s.in_app = true;
                s.dirty = true;
            }
            Action::Loaded => {
                s.film = Film::Moves;
                s.dirty = true;
            }
            Action::Failed => {
                s.film = Film::Unknown;
                s.failed = true;
                s.dwell.failed((), s.now);
                s.dirty = true;
            }
            Action::Evict => s.film = Film::Unknown,
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a picture that flies past is not downloaded",
                "□ (asked ⇒ asked − first_drawn ≥ DWELL)",
                |_, s: &State| s.asked.is_none_or(|at| at >= DWELL_MS),
            ),
            Rule::always(
                "a failed download is not repeated at once",
                "□ (failed ∧ now < RETRY ⇒ ¬asked_again)",
                |_, s: &State| !s.asked_again,
            ),
            Rule::step(
                "nothing turns under a sheet or in the background",
                "□ (draw ∧ (sheets > 0 ∨ ¬in_app) ⇒ no timer)",
                |_, s: &State, action, t: &State| {
                    *action != Action::Draw || s.seen() || !t.set_timer
                },
            ),
            Rule::always(
                "what one sees goes on",
                "□ (seen ⇒ dirty ∨ wake ∨ loading)",
                |_, s: &State| {
                    !(s.seen() && s.now < END_MS)
                        || s.dirty
                        || s.wake.is_some()
                        || s.film == Film::Loading
                },
            ),
            Rule::possible("it moves", "∃◇ moves", |_, s: &State| {
                s.film == Film::Moves
            }),
        ]
    }
}

#[test]
fn a_picture_starts_to_move_and_goes_on_in_every_order() {
    check(&Row);
}

/// Two loads of one thumbnail, with either decode free to finish first.
struct Reload;

#[derive(Clone, Debug)]
struct Thumbnail {
    pending: Option<Decode>,
    jobs: Vec<Decode>,
    loaded: u64,
    accepted: Option<Decode>,
}

#[derive(Clone, Debug)]
enum Event {
    Load,
    Evict,
    Finish(Decode),
}

impl Model for Reload {
    type State = Thumbnail;
    type Action = Event;

    fn start(&self) -> Thumbnail {
        Thumbnail {
            pending: None,
            jobs: Vec::new(),
            loaded: 0,
            accepted: None,
        }
    }

    fn actions(&self, s: &Thumbnail) -> Vec<Event> {
        let mut events: Vec<_> = s.jobs.iter().copied().map(Event::Finish).collect();
        if s.pending.is_some() || s.accepted.is_some() {
            events.push(Event::Evict);
        } else if s.loaded < 2 {
            events.push(Event::Load);
        }
        events
    }

    fn must_happen(&self, event: &Event) -> bool {
        matches!(event, Event::Finish(_))
    }

    fn apply(&self, s: &mut Thumbnail, event: &Event) {
        match *event {
            Event::Load => {
                s.loaded += 1;
                let id = Decode(s.loaded);
                s.pending = Some(id);
                s.jobs.push(id);
            }
            Event::Evict => {
                s.pending = None;
                s.accepted = None;
            }
            Event::Finish(id) => {
                s.jobs.retain(|job| *job != id);
                if s.pending.is_some_and(|pending| pending.accepts(id)) {
                    s.pending = None;
                    s.accepted = Some(id);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only the latest avatar decode can replace the first frame",
                "□ (accepted ≠ ∅ ⇒ accepted = loaded)",
                |_, s: &Thumbnail| s.accepted.is_none_or(|id| id.0 == s.loaded),
            ),
            Rule::possible(
                "the new avatar can finish before the old one",
                "∃◇ (accepted = 2 ∧ 1 ∈ jobs)",
                |_, s: &Thumbnail| s.accepted == Some(Decode(2)) && s.jobs.contains(&Decode(1)),
            ),
        ]
    }
}

#[test]
fn avatar_decodes_finish_in_every_order_across_eviction() {
    check(&Reload);
}
