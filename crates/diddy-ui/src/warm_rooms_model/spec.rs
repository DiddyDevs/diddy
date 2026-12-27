//! Reading rooms ahead while messages come, rooms are opened and the window loses the focus, in
//! every order: each room has its newest messages at hand in the end, and none is read too often.

use diddy_spec::{Model, Rule, check};

use super::*;

const ROOMS: [&str; 2] = ["!a:x", "!b:x"];
/// How often a message comes, and how often the window becomes active or stops being it.
const NEWS: u8 = 2;
const TURNS: u8 = 2;
/// [`REST`] and the wait after a change of the room list, in the steps in which the model's time
/// passes.
const RESTING: u32 = 3;
const SETTLED: u32 = 1;
/// How long time goes on when no timer waits for it.
const TIME: u32 = 3;

/// Time is counted from here.
struct Rooms(Instant);

#[derive(Clone, Copy, Debug)]
enum Action {
    News(usize),
    /// The window becomes active or stops being it.
    Turn,
    /// The user opens the first room, once, and leaves it again.
    Open,
    Leave,
    /// The timer goes off.
    Look,
    /// What was asked for from the store is there.
    Done,
    Tick,
}

/// The messages of a room up to this one.
type UpTo = u64;

#[derive(Clone, Debug)]
struct State {
    warm: WarmRooms,
    timer: Option<u32>,
    now: u32,
    newest: [UpTo; 2],
    at_hand: [UpTo; 2],
    /// Asked for from the store, the oldest first.
    asked: Vec<(usize, UpTo)>,
    /// When each room was asked for last.
    last: [Option<u32>; 2],
    /// A room was asked for although it had to rest.
    too_soon: bool,
    active: bool,
    open: bool,
    opened: bool,
    news: u8,
    turns: u8,
}

impl State {
    fn rooms(&self) -> [RoomSummary; 2] {
        [0, 1].map(|room| RoomSummary {
            id: ROOMS[room].to_owned(),
            recency: Some(self.newest[room]),
            ..Default::default()
        })
    }

    fn rested(&self, room: usize) -> bool {
        self.last[room].is_none_or(|last| self.now >= last + RESTING)
    }

    /// Whether the room has news to be read ahead: not the open one.
    fn is_behind(&self, room: usize) -> bool {
        !(self.open && room == 0) && self.at_hand[room] != self.newest[room]
    }
}

impl Rooms {
    /// The time after so many steps.
    fn at(&self, steps: u32) -> Instant {
        self.0 + REST * steps / RESTING
    }

    fn plan(&self, state: &mut State, wait: u32) {
        let wait_for = REST * wait / RESTING;
        if state.warm.plan(self.at(state.now), wait_for) {
            state.timer = Some(state.now + wait);
        }
    }
}

impl Model for Rooms {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            warm: WarmRooms::default(),
            timer: None,
            now: 0,
            newest: [1, 2],
            at_hand: [0, 0],
            asked: Vec::new(),
            last: [None, None],
            too_soon: false,
            active: true,
            open: false,
            opened: false,
            news: 0,
            turns: 0,
        };
        self.plan(&mut state, SETTLED);
        state
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if state.news < NEWS {
            actions.extend([Action::News(0), Action::News(1)]);
        }
        if state.turns < TURNS {
            actions.push(Action::Turn);
        }
        if state.open {
            actions.push(Action::Leave);
        } else if !state.opened {
            actions.push(Action::Open);
        }
        if state.timer.is_some_and(|due| due <= state.now) {
            actions.push(Action::Look);
        }
        if !state.asked.is_empty() {
            actions.push(Action::Done);
        }
        if state.now < TIME || state.timer.is_some_and(|due| due > state.now) {
            actions.push(Action::Tick);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Look | Action::Done | Action::Tick)
    }

    fn apply(&self, state: &mut State, action: &Action) {
        match *action {
            Action::News(room) => {
                state.news += 1;
                state.newest[room] = state.newest[0].max(state.newest[1]) + 1;
                self.plan(state, SETTLED);
            }
            Action::Turn => {
                state.turns += 1;
                state.active = !state.active;
                if state.active {
                    self.plan(state, 0);
                }
            }
            Action::Open => {
                (state.open, state.opened) = (true, true);
                let rooms = state.rooms();
                state.warm.visited(ROOMS[0], &rooms);
            }
            Action::Leave => {
                state.open = false;
                state.at_hand[0] = state.newest[0];
                let rooms = state.rooms();
                state.warm.visited(ROOMS[0], &rooms);
            }
            Action::Look => {
                state.timer = None;
                state.warm.woke();
                let rooms = state.rooms();
                let open = state.open.then_some(ROOMS[0]);
                let now = self.at(state.now);
                match state.warm.next(&rooms, open, state.active, now) {
                    Next::Read(id) => {
                        let room = usize::from(id == ROOMS[1]);
                        state.asked.push((room, state.newest[room]));
                        state.too_soon |= !state.rested(room);
                        state.last[room] = Some(state.now);
                    }
                    Next::Wait(rest) => {
                        let step = (REST / RESTING).as_millis();
                        self.plan(state, rest.as_millis().div_ceil(step) as u32);
                    }
                    Next::Nothing => {}
                }
            }
            Action::Done => {
                let (room, up_to) = state.asked.remove(0);
                if state.warm.done(ROOMS[room]) {
                    state.at_hand[room] = up_to;
                }
                self.plan(state, 0);
            }
            Action::Tick => state.now += 1,
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the newest messages of every room are at hand in the end",
                "◇□ (active ⇒ ∀ r ≠ open: at_hand[r] = newest[r])",
                |_, s: &State| !s.active || (0..2).all(|room| !s.is_behind(room)),
            ),
            Rule::always(
                "a room rests between two reads",
                "□ ¬too_soon",
                |_, s: &State| !s.too_soon,
            ),
            Rule::step(
                "a room with news that has rested is read at the next look",
                "□ (look ∧ active ∧ asked = ∅ ∧ ∃ r: behind(r) ∧ rested(r) ⇒ asked′ ≠ ∅)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Look)
                        || !before.active
                        || !before.asked.is_empty()
                        || !(0..2).any(|room| before.is_behind(room) && before.rested(room))
                        || !after.asked.is_empty()
                },
            ),
            Rule::step(
                "news are looked at soon, however long another room rests",
                "□ (news ⇒ timer′ ≤ now + settled)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::News(_))
                        || after.timer.is_some_and(|due| due <= before.now + SETTLED)
                },
            ),
            Rule::step(
                "nothing is read while no window is active",
                "□ (look ∧ ¬active ⇒ asked′ = asked)",
                |_, before: &State, action: &Action, after: &State| {
                    !matches!(action, Action::Look) || before.active || after.asked == before.asked
                },
            ),
        ]
    }
}

#[test]
fn rooms_have_their_newest_messages_at_hand_and_are_not_read_too_often() {
    check(&Rooms(Instant::now()));
}
