//! Opening, leaving, preparing and dropping rooms in every order: a room the UI shows gets its
//! messages, whatever happens between the steps of opening it.

use std::collections::BTreeMap;
use std::fmt;

use diddy_spec::{Model, Rule, check};

use super::*;

const ROOMS: [&str; 2] = ["!a:x", "!b:x"];
/// Rooms with a long history, enough to leave no room for one that is not open.
const OTHERS: [&str; MIN_CACHED_TIMELINES] = ["!1:x", "!2:x", "!3:x"];
/// How often the user opens a room, and how often others get into the way.
const OPENS: usize = 3;
const DISTURBED: usize = 2;

struct Rooms;

/// The steps of opening a room, each after a wait.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// The timeline is looked up or built.
    Build,
    /// What the room showed before stops.
    Switch,
    /// Its messages go out.
    Start,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Open(&'static str),
    Leave,
    /// The next step of a request.
    Goes(u64),
    OthersPrepared,
    /// The window closed or the user went away.
    NobodyLooks,
}

#[derive(Debug, Default, Clone)]
struct Seen {
    /// The rooms with a timeline, the one used last at the end.
    cached: Vec<String>,
    shown: Option<(&'static str, u64)>,
    running: BTreeMap<u64, (&'static str, Step)>,
    /// The request whose messages the UI gets.
    sends: Option<u64>,
    opens: usize,
    disturbed: usize,
}

/// The cache cannot be copied, so a state is the way there. Two are the same if they look the same.
#[derive(Clone, Default)]
struct State {
    way: Vec<Action>,
    seen: Seen,
}

impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.seen.fmt(f)
    }
}

fn id(room: &str) -> OwnedRoomId {
    RoomId::parse(room).unwrap()
}

fn leave(cache: &Timelines<()>, seen: &mut Seen) {
    if let Some((room, _)) = seen.shown.take() {
        cache.close_view(&id(room));
        seen.sends = None;
    }
}

fn step(cache: &Timelines<()>, seen: &mut Seen, action: Action) {
    match action {
        Action::Open(room) => {
            seen.opens += 1;
            leave(cache, seen);
            let seq = cache.begin_view(&id(room));
            seen.shown = Some((room, seq));
            seen.running.insert(seq, (room, Step::Build));
        }
        Action::Leave => leave(cache, seen),
        Action::Goes(seq) => {
            let (room, step) = seen.running.remove(&seq).unwrap();
            let next = match step {
                Step::Build => {
                    if cache.get(&id(room)).is_none() {
                        cache.insert(id(room), Arc::new(()));
                    }
                    Some(Step::Switch)
                }
                Step::Switch => cache
                    .switch_view(&id(room), seq, None)
                    .then_some(Step::Start),
                Step::Start => {
                    cache.start_tasks(&id(room), seq, || {
                        seen.sends = Some(seq);
                        Vec::new()
                    });
                    None
                }
            };
            if let Some(next) = next {
                seen.running.insert(seq, (room, next));
            }
        }
        Action::OthersPrepared => {
            seen.disturbed += 1;
            for room in OTHERS {
                cache.insert(id(room), Arc::new(()));
                if let Some(items) = cache.item_counter(&id(room)) {
                    items.store(MAX_IDLE_ITEMS + 1, Ordering::Relaxed);
                }
            }
        }
        Action::NobodyLooks => {
            seen.disturbed += 1;
            cache.drop_idle();
        }
    }
}

impl Model for Rooms {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, State { seen, .. }: &State) -> Vec<Action> {
        let mut actions: Vec<Action> = seen.running.keys().map(|&seq| Action::Goes(seq)).collect();
        if seen.opens < OPENS {
            actions.extend(ROOMS.map(Action::Open));
        }
        if seen.shown.is_some() {
            actions.push(Action::Leave);
        }
        if seen.disturbed < DISTURBED {
            actions.extend([Action::OthersPrepared, Action::NobodyLooks]);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Goes(_))
    }

    fn apply(&self, state: &mut State, action: &Action) {
        state.way.push(*action);
        let cache = Timelines::default();
        let mut seen = Seen::default();
        for &action in &state.way {
            step(&cache, &mut seen, action);
        }
        let entries = &cache.lock().entries;
        let mut cached: Vec<_> = entries.iter().collect();
        cached.sort_by_key(|(_, entry)| entry.last_used);
        seen.cached = cached.into_iter().map(|(id, _)| id.to_string()).collect();
        state.seen = seen;
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the room on screen gets its messages in the end",
                "◇□ sends = shown",
                |_, State { seen, .. }: &State| seen.sends == seen.shown.map(|(_, seq)| seq),
            ),
            Rule::always(
                "only the newest request sends messages",
                "□ (sends ≠ ∅ ⇒ sends = shown)",
                |_, State { seen, .. }: &State| {
                    seen.sends.is_none() || seen.sends == seen.shown.map(|(_, seq)| seq)
                },
            ),
            Rule::possible(
                "a room that is not on screen loses its timeline",
                "∃◇ (a was opened ∧ a ∉ cached ∧ sends = b)",
                |_, State { seen, .. }: &State| {
                    seen.opens > 1
                        && seen.sends.is_some()
                        && seen.shown.is_some_and(|(room, _)| room == ROOMS[1])
                        && !seen.cached.iter().any(|room| room == ROOMS[0])
                },
            ),
        ]
    }
}

#[test]
fn a_room_that_is_opened_shows_its_messages_whatever_else_happens() {
    check(&Rooms);
}
