//! What stays decoded in every order in which rooms can be opened and left,
//! pictures can arrive, time can pass and the window can be hidden.

use diddy_spec::{Model, Rule, check};

use super::*;

/// Two do not fit.
const PHOTO: usize = MAX_BYTES / 3 * 2;
const AVATAR: usize = 1000;
/// Rooms with a photo each, and an avatar in a list that does not draw.
const ROOMS: usize = 2;
/// Times that time passes.
const WAITS: u8 = 4;
const LIST: usize = 9;

struct Rooms;

#[derive(Clone, Debug)]
struct State {
    now: Duration,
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
        let mut near: Vec<_> = self.0.near.values().flatten().collect();
        near.sort_unstable();
        let mut left: Vec<_> = self.0.left.iter().collect();
        left.sort_unstable();
        write!(f, "{visible:?} {near:?} {left:?} {}", self.0.hidden)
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
        ledger.insert(LIST, AVATAR, Duration::ZERO);
        State {
            now: Duration::ZERO,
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
                s.ledger.0.insert(room, PHOTO, s.now);
                s.trim();
            }
            Action::Wait(time) => {
                s.now += time;
                s.waits += 1;
                // The timer runs whenever something ages.
                if s.ledger.0.next_sweep(s.now) == Some(Duration::ZERO) {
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
    check(&Rooms);
}

/// A room with a photo in every row. One row is on screen, and the next two are
/// read ahead.
struct Scrolled;

/// Three fit.
const SCROLLED_PHOTO: usize = MAX_BYTES / 3;
const ROWS: usize = 4;
const PAUSES: u8 = 2;

#[derive(Clone, Debug)]
struct Scroll {
    now: Duration,
    pauses: u8,
    ledger: Sorted,
    loading: [bool; ROWS],
    row: usize,
    down: bool,
    /// When it was rendered last.
    rendered: Duration,
}

#[derive(Clone, Copy, Debug)]
enum Turn {
    Scroll { down: bool },
    Render,
    Arrive(usize),
    Wait(Duration),
}

impl Scroll {
    fn has(&self, row: usize) -> bool {
        self.ledger.0.entries.contains_key(&row)
    }

    fn row_after(&self, rows: usize, down: bool) -> Option<usize> {
        if down {
            Some(self.row + rows).filter(|row| *row < ROWS)
        } else {
            self.row.checked_sub(rows)
        }
    }

    fn next(&self) -> Vec<usize> {
        let next = |rows| self.row_after(rows, self.down);
        [1, 2].into_iter().filter_map(next).collect()
    }

    fn render(&mut self) {
        let next = self.next();
        let ledger = &mut self.ledger.0;
        ledger.clear_view(&0, self.now);
        ledger.visible.entry(0).or_default();
        ledger.draw(&self.row, Some(0), self.now);
        let mut load = ledger.read_ahead(0, next, SCROLLED_PHOTO, self.now);
        if !self.has(self.row) {
            load.push(self.row);
        }
        for row in load {
            self.loading[row] = true;
        }
        self.rendered = self.now;
    }
}

impl Model for Scrolled {
    type State = Scroll;
    type Action = Turn;

    fn start(&self) -> Scroll {
        let mut scroll = Scroll {
            now: Duration::ZERO,
            pauses: 0,
            ledger: Sorted(Ledger::default()),
            loading: [false; ROWS],
            row: 0,
            down: true,
            rendered: Duration::ZERO,
        };
        scroll.render();
        scroll
    }

    fn actions(&self, s: &Scroll) -> Vec<Turn> {
        let mut actions = vec![Turn::Render];
        let ways = [true, false].into_iter();
        let ways = ways.filter(|down| s.row_after(1, *down).is_some());
        actions.extend(ways.map(|down| Turn::Scroll { down }));
        let coming = (0..ROWS).filter(|row| s.loading[*row]);
        actions.extend(coming.map(Turn::Arrive));
        if s.pauses < PAUSES {
            actions.extend([STILL_WANTED, KEEP_PIXELS].map(Turn::Wait));
        }
        actions
    }

    fn must_happen(&self, action: &Turn) -> bool {
        matches!(action, Turn::Arrive(_) | Turn::Wait(_))
    }

    fn apply(&self, s: &mut Scroll, action: &Turn) {
        match *action {
            Turn::Scroll { down } => {
                s.row = s.row_after(1, down).expect("a row there");
                s.down = down;
                s.render();
            }
            Turn::Render => s.render(),
            Turn::Arrive(row) => {
                s.loading[row] = false;
                let ledger = &mut s.ledger.0;
                if !ledger.scrolled_past(&row, Some(0), s.now) {
                    ledger.insert(row, SCROLLED_PHOTO, s.now);
                    ledger.trim(s.now);
                }
            }
            Turn::Wait(time) => {
                s.now += time;
                s.pauses += 1;
                if s.ledger.0.next_sweep(s.now) == Some(Duration::ZERO) {
                    s.ledger.0.sweep(s.now);
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the photo on screen stays",
                "□ (row = r ⇒ pixels(r) ∨ loading(r))",
                |_, s: &Scroll| s.has(s.row) || s.loading[s.row],
            ),
            Rule::always(
                "photos off screen keep to the budget",
                "□ bytes ≤ MAX_BYTES",
                |_, s: &Scroll| s.ledger.0.bytes <= MAX_BYTES,
            ),
            Rule::step(
                "a photo that is read ahead is kept",
                "□ (Arrive(r) ∧ r ∈ next ⇒ pixels′(r))",
                |_, s: &Scroll, action, t: &Scroll| match action {
                    Turn::Arrive(row) => !s.next().contains(row) || t.has(*row),
                    _ => true,
                },
            ),
            Rule::step(
                "a photo that was on screen a moment ago is kept if it fits in",
                "□ (Arrive(r) ∧ now − left(r) < STILL_WANTED ∧ bytes + PHOTO ≤ MAX_BYTES ⇒ pixels′(r))",
                |_, s: &Scroll, action, t: &Scroll| {
                    let Turn::Arrive(row) = action else {
                        return true;
                    };
                    let left = s.ledger.0.left.get(row);
                    let recent = left.is_some_and(|left| s.now - *left < STILL_WANTED);
                    let fits = s.ledger.0.bytes + SCROLLED_PHOTO <= MAX_BYTES;
                    !recent || !fits || t.has(*row)
                },
            ),
            Rule::step(
                "scrolling on finds the photo there",
                "□ (Scroll(way) ∧ loading = ∅ ∧ now − rendered < KEEP_PIXELS ⇒ pixels′(row′))",
                |_, s: &Scroll, action, t: &Scroll| {
                    let on = matches!(action, Turn::Scroll { down } if *down == s.down);
                    let loaded = s.loading == [false; ROWS];
                    let recent = s.now - s.rendered < KEEP_PIXELS;
                    !on || !loaded || !recent || t.has(t.row)
                },
            ),
        ]
    }
}

#[test]
fn scrolling_on_meets_photos() {
    check(&Scrolled);
}
