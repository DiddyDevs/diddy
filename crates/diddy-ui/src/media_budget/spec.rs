//! What stays decoded in every order in which rooms can be opened and left,
//! pictures can arrive, time can pass and the window can be hidden, on a 1×
//! and on a 2× screen.

use diddy_spec::{Model, Rule, check};

use super::*;

const AVATAR: usize = 1000;
/// Rooms with a photo each, and an avatar in a list that does not draw.
const ROOMS: usize = 2;
/// Times that time passes.
const WAITS: u8 = 4;
const LIST: usize = 9;

/// The longest side of a preview on the screen ([`crate::preview_shrink::side`]).
struct Rooms(u32);

#[derive(Clone, Debug)]
struct State {
    now: Duration,
    due: Option<Duration>,
    waits: u8,
    ledger: Sorted,
    open: Option<usize>,
    loading: [bool; ROOMS],
    /// Pictures whose pixels are held, and whose texture is.
    pixels: [bool; ROOMS],
    texture: [bool; ROOMS],
    avatar: bool,
    left: [Option<Duration>; ROOMS],
}

/// The ledger with a `Debug` that does not depend on the hash order.
#[derive(Clone)]
struct Sorted(Ledger<usize, usize>);

impl std::fmt::Debug for Sorted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut entries: Vec<_> = self.0.entries.iter().collect();
        entries.sort_by_key(|(_, entry)| entry.seq);
        // The order of the draws counts, not their number.
        for (key, entry) in entries {
            write!(
                f,
                "{key}:{:?}/{:?}{} ",
                entry.drawn, entry.seen, entry.texture
            )?;
        }
        let mut visible: Vec<_> = self.0.visible.values().flatten().collect();
        visible.sort_unstable();
        write!(f, "{visible:?} {}", self.0.hidden)
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open(usize),
    Leave,
    Arrive(usize),
    Wait(Duration),
    Hide(bool),
}

impl State {
    fn free(&mut self, freed: Vec<Freed<usize>>) {
        for freed in freed {
            match freed {
                Freed::Texture(key) => self.texture[key] = false,
                Freed::Pixels(LIST) => self.avatar = false,
                Freed::Pixels(key) => {
                    self.pixels[key] = false;
                    self.texture[key] = false;
                }
            }
        }
    }

    fn trim(&mut self) {
        let freed = self.ledger.0.trim(self.now);
        self.free(freed.into_iter().map(Freed::Pixels).collect());
    }

    fn draw(&mut self, room: usize) {
        let ledger = &mut self.ledger.0;
        ledger.clear_view(&0, self.now);
        ledger.visible.entry(0).or_default();
        ledger.draw(&room, Some(0), self.now);
        if self.pixels[room] {
            self.texture[room] = true;
        } else {
            self.loading[room] = true;
        }
    }

    fn leave(&mut self) {
        if let Some(room) = self.open.take() {
            self.left[room] = Some(self.now);
            self.ledger.0.clear_view(&0, self.now);
            self.trim();
        }
    }
}

impl Model for Rooms {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut ledger = Ledger::default();
        ledger.fit(self.0);
        ledger.insert(LIST, AVATAR, Duration::ZERO);
        State {
            now: Duration::ZERO,
            due: None,
            waits: 0,
            ledger: Sorted(ledger),
            open: None,
            loading: [false; ROOMS],
            pixels: [false; ROOMS],
            texture: [false; ROOMS],
            avatar: true,
            left: [None; ROOMS],
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for room in 0..ROOMS {
            if s.open != Some(room) && !s.ledger.0.hidden {
                actions.push(Action::Open(room));
            }
            if s.loading[room] {
                actions.push(Action::Arrive(room));
            }
        }
        if s.open.is_some() {
            actions.push(Action::Leave);
        }
        if s.waits < WAITS {
            actions.extend([KEEP_TEXTURE, KEEP_PIXELS].map(Action::Wait));
        }
        actions.push(Action::Hide(!s.ledger.0.hidden));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Arrive(_) | Action::Wait(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Open(room) => {
                s.leave();
                s.open = Some(room);
                s.draw(room);
            }
            Action::Leave => s.leave(),
            Action::Arrive(room) => {
                s.loading[room] = false;
                s.pixels[room] = true;
                s.texture[room] = s.open == Some(room);
                // Two do not fit.
                let photo = s.ledger.0.max_bytes / 3 * 2;
                s.ledger.0.insert(room, photo, s.now);
                s.trim();
            }
            Action::Wait(time) => {
                s.now += time;
                s.waits += 1;
                // The timer runs whenever something ages.
                if s.due.is_some_and(|due| due <= s.now) {
                    s.due = None;
                    let freed = s.ledger.0.sweep(s.now);
                    s.free(freed);
                }
            }
            Action::Hide(hidden) => {
                s.ledger.0.hidden = hidden;
                let freed = s.ledger.0.sweep(s.now);
                s.free(freed);
            }
        }
        s.due = s.ledger.0.deadline(s.now, s.due);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the picture of the open room stays",
                "□ (open(r) ⇒ pixels(r) ∨ loading(r))",
                |_, s: &State| s.open.is_none_or(|room| s.pixels[room] || s.loading[room]),
            ),
            Rule::always(
                "photos never push out the avatars",
                "□ avatar",
                |_, s: &State| s.avatar,
            ),
            Rule::step(
                "a room left a moment ago shows its picture at once",
                "□ (Wait ∧ now′ − left(r) < KEEP_PIXELS ∧ ¬hidden ∧ ¬over_budget ∧ pixels(r) ⇒ pixels′(r))",
                |_, s: &State, action, t: &State| {
                    let waited = matches!(action, Action::Wait(_));
                    let forced = s.ledger.0.hidden || s.ledger.0.over_budget();
                    (0..ROOMS).all(|room| {
                        let recent = s.left[room].is_some_and(|at| t.now - at < KEEP_PIXELS);
                        !waited || !recent || forced || !s.pixels[room] || t.pixels[room]
                    })
                },
            ),
            Rule::step(
                "a newly idle texture expires on time",
                "□ (Wait(KEEP_TEXTURE) ∧ open ≠ r ⇒ ¬texture′(r))",
                |_, s: &State, action, t: &State| {
                    !matches!(action, Action::Wait(time) if *time == KEEP_TEXTURE)
                        || (0..ROOMS).all(|room| s.open == Some(room) || !t.texture[room])
                },
            ),
            Rule::step(
                "what nobody has seen for long is gone",
                "□ (Wait(KEEP_PIXELS) ∧ open ≠ r ⇒ ¬pixels′(r))",
                |_, s: &State, action, t: &State| {
                    !matches!(action, Action::Wait(time) if *time == KEEP_PIXELS)
                        || (0..ROOMS).all(|room| s.open == Some(room) || !t.pixels[room])
                },
            ),
            Rule::step(
                "a hidden window keeps no other room's picture",
                "□ (Hide ∧ open ≠ r ⇒ ¬pixels′(r))",
                |_, s: &State, action, t: &State| {
                    !matches!(action, Action::Hide(true))
                        || (0..ROOMS).all(|room| s.open == Some(room) || !t.pixels[room])
                },
            ),
            Rule::always(
                "the account agrees with what is held",
                "□ (pixels(r) ⇔ r ∈ entries)",
                |_, s: &State| {
                    (0..ROOMS).all(|room| s.pixels[room] == s.ledger.0.entries.contains_key(&room))
                },
            ),
            Rule::possible(
                "a room can be left without losing its picture",
                "∃◇ (pixels(r) ∧ open ≠ r ∧ ¬over_budget)",
                |_, s: &State| {
                    let kept = |room: usize| s.pixels[room] && s.left[room].is_some();
                    !s.ledger.0.over_budget()
                        && (0..ROOMS).any(|room| s.open != Some(room) && kept(room))
                },
            ),
        ]
    }
}

#[test]
fn pictures_stay_as_long_as_they_are_needed() {
    for side in [400, 800] {
        check(&Rooms(side));
    }
}
