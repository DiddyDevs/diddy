//! Opening, leaving, preparing and dropping rooms in every order: a room the UI shows gets its
//! messages, whatever happens between the steps of opening it. And which rooms the sync stays
//! subscribed to meanwhile, see [`KEPT_ROOMS`], and when the server hears what was read, see
//! [`Reads`].

use std::collections::{BTreeMap, BTreeSet};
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

/// The other rooms that, together with one of [`ROOMS`], fill what is kept.
const MORE: [&str; KEPT_ROOMS - 1] = ["!4:x", "!5:x", "!6:x", "!7:x"];

struct Subscriptions;

/// The steps of the subscriptions. Those under way are the waiting parts of opening and closing a
/// room and of releasing memory; each takes its turn at the subscriptions as one step.
#[derive(Clone, Copy, Debug)]
enum Turn {
    Open(&'static str),
    Close,
    Subscribes(u64),
    Closed,
    /// Sync says that the user is no longer in the room.
    Removed(&'static str),
    /// The user looks into [`MORE`], one after another.
    Others,
    /// The window closed or the user went away.
    Away,
    Released,
    /// The account leaves the screen and goes on syncing.
    Background,
    /// The server ends the sliding sync session, and the SDK forgets what was subscribed.
    Expired,
    /// Signing out, or clearing the cache: a new session.
    NewSession,
}

#[derive(Debug, Default, Clone)]
struct Told {
    /// What the SDK was last told to subscribe to.
    sdk: BTreeSet<String>,
    /// The cache's own list, in its order: states that differ in it are not the same.
    list: Vec<OwnedRoomId>,
    shown: Option<(&'static str, u64)>,
    /// Requests whose subscription is still to come.
    opening: BTreeMap<u64, &'static str>,
    closing: bool,
    releasing: bool,
    removed: BTreeSet<&'static str>,
    /// The rooms that have to stay subscribed, the one subscribed last at the end.
    recent: Vec<String>,
    /// The rooms opened in this session.
    opened: BTreeSet<String>,
    /// The session ended after the room on screen was subscribed.
    expired: bool,
    opens: usize,
    disturbed: usize,
}

#[derive(Clone, Default)]
struct Kept {
    way: Vec<Turn>,
    told: Told,
}

impl fmt::Debug for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.told.fmt(f)
    }
}

fn tell(sdk: &mut BTreeSet<String>, rooms: Option<Vec<OwnedRoomId>>) {
    if let Some(rooms) = rooms {
        *sdk = rooms.iter().map(ToString::to_string).collect();
    }
}

fn joined<'a>(removed: &'a BTreeSet<&str>) -> impl Fn(&RoomId) -> bool + 'a {
    |room| !removed.contains(room.as_str())
}

fn keeps(recent: &mut Vec<String>, room: &str, removed: &BTreeSet<&str>) {
    recent.retain(|other| other != room && !removed.contains(other.as_str()));
    recent.push(room.to_owned());
    recent.drain(..recent.len().saturating_sub(KEPT_ROOMS));
}

fn close(cache: &Timelines<()>, told: &mut Told) {
    if let Some((room, _)) = told.shown.take() {
        cache.close_view(&id(room));
        told.closing = true;
    }
}

fn turn(cache: &Timelines<()>, told: &mut Told, turn: Turn) {
    match turn {
        Turn::Open(room) => {
            told.opens += 1;
            close(cache, told);
            let seq = cache.begin_view(&id(room));
            told.shown = Some((room, seq));
            told.opening.insert(seq, room);
            told.opened.insert(room.to_owned());
            told.expired = false;
        }
        Turn::Close => close(cache, told),
        Turn::Subscribes(seq) => {
            let room = told.opening.remove(&seq).unwrap();
            let rooms = cache.subscribe(&id(room), seq, joined(&told.removed));
            if rooms.is_some() {
                keeps(&mut told.recent, room, &told.removed);
                told.expired = false;
            }
            tell(&mut told.sdk, rooms);
        }
        Turn::Closed => {
            told.closing = false;
            tell(&mut told.sdk, cache.let_go(joined(&told.removed)));
            let shown = told.shown.map(|(room, _)| room);
            told.recent.retain(|room| {
                !told.removed.contains(room.as_str()) || shown == Some(room.as_str())
            });
        }
        Turn::Removed(room) => {
            told.disturbed += 1;
            told.removed.insert(room);
            told.recent.retain(|other| other != room);
        }
        Turn::Others => {
            told.disturbed += 1;
            close(cache, told);
            for room in MORE {
                let seq = cache.begin_view(&id(room));
                told.opened.insert(room.to_owned());
                tell(
                    &mut told.sdk,
                    cache.subscribe(&id(room), seq, joined(&told.removed)),
                );
                cache.close_view(&id(room));
                keeps(&mut told.recent, room, &told.removed);
            }
        }
        Turn::Away => {
            told.disturbed += 1;
            told.releasing = true;
        }
        Turn::Released => {
            told.releasing = false;
            tell(&mut told.sdk, cache.let_go(|_| false));
            let shown = told.shown.map(|(room, _)| room);
            told.recent.retain(|room| shown == Some(room.as_str()));
        }
        Turn::Background => {
            told.disturbed += 1;
            tell(&mut told.sdk, cache.leave_screen());
            let shown = told.shown.take().map(|(room, _)| room);
            told.recent.retain(|room| shown == Some(room.as_str()));
        }
        Turn::Expired => {
            told.disturbed += 1;
            told.sdk.clear();
            told.recent.clear();
            told.expired = true;
        }
        Turn::NewSession => {
            told.disturbed += 1;
            cache.clear();
            told.shown = None;
            told.sdk.clear();
            told.recent.clear();
            told.opened.clear();
        }
    }
}

impl Model for Subscriptions {
    type State = Kept;
    type Action = Turn;

    fn start(&self) -> Kept {
        Kept::default()
    }

    fn actions(&self, Kept { told, .. }: &Kept) -> Vec<Turn> {
        let mut actions: Vec<Turn> = told.opening.keys().map(|&s| Turn::Subscribes(s)).collect();
        if told.closing {
            actions.push(Turn::Closed);
        }
        if told.releasing {
            actions.push(Turn::Released);
        }
        if told.opens < OPENS {
            let joined = ROOMS
                .into_iter()
                .filter(|room| !told.removed.contains(room));
            actions.extend(joined.map(Turn::Open));
        }
        if told.shown.is_some() {
            actions.push(Turn::Close);
        }
        if told.disturbed < DISTURBED {
            actions.extend([
                Turn::Others,
                Turn::Away,
                Turn::Background,
                Turn::Expired,
                Turn::NewSession,
            ]);
            let left = ROOMS
                .into_iter()
                .filter(|room| !told.removed.contains(room));
            actions.extend(left.map(Turn::Removed));
        }
        actions
    }

    fn must_happen(&self, action: &Turn) -> bool {
        matches!(action, Turn::Subscribes(_) | Turn::Closed | Turn::Released)
    }

    fn apply(&self, state: &mut Kept, action: &Turn) {
        state.way.push(*action);
        let cache = Timelines::default();
        let mut told = Told::default();
        for &action in &state.way {
            turn(&cache, &mut told, action);
        }
        told.list.clone_from(&cache.lock().subscribed);
        state.told = told;
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the room on screen is subscribed",
                "◇□ (shown ≠ ∅ ∧ ¬expired ⇒ shown ∈ sdk)",
                |_, Kept { told, .. }: &Kept| {
                    told.expired || told.shown.is_none_or(|(room, _)| told.sdk.contains(room))
                },
            ),
            Rule::always(
                "the rooms opened last stay subscribed",
                "□ recent ⊆ sdk",
                |_, Kept { told, .. }: &Kept| told.recent.iter().all(|r| told.sdk.contains(r)),
            ),
            Rule::always(
                "only so many rooms are subscribed",
                "□ |sdk| ≤ kept",
                |_, Kept { told, .. }: &Kept| told.sdk.len() <= KEPT_ROOMS,
            ),
            Rule::always(
                "only rooms opened in this session are subscribed",
                "□ sdk ⊆ opened",
                |_, Kept { told, .. }: &Kept| told.sdk.is_subset(&told.opened),
            ),
            Rule::step(
                "a room the user left goes with the next one opened or closed",
                "□ (opened ∨ closed ⇒ ∀ r ∈ removed: r ∈ sdk′ ⇒ r = shown)",
                |_, Kept { told, .. }: &Kept, action, Kept { told: after, .. }: &Kept| {
                    let took_turn = match action {
                        Turn::Closed => true,
                        Turn::Subscribes(seq) => told.shown.is_some_and(|(_, s)| s == *seq),
                        _ => false,
                    };
                    !took_turn
                        || after.removed.iter().all(|room| {
                            !after.sdk.contains(*room)
                                || after.shown.is_some_and(|(shown, _)| shown == *room)
                        })
                },
            ),
            Rule::step(
                "an account in the background keeps at most the room it showed",
                "□ (background ⇒ sdk′ ⊆ {shown})",
                |_, Kept { told, .. }: &Kept, action, Kept { told: after, .. }: &Kept| {
                    !matches!(action, Turn::Background)
                        || after
                            .sdk
                            .iter()
                            .all(|room| told.shown.is_some_and(|(shown, _)| shown == room))
                },
            ),
        ]
    }
}

#[test]
fn going_back_to_a_room_opened_lately_needs_no_new_subscription() {
    check(&Subscriptions);
}

/// How many messages the user sees, and how often they mark the room as read by hand.
const SEEN: u8 = 3;
const BY_HAND: u8 = 1;
/// [`READ_RECEIPT_WINDOW`], in the steps in which the model's time passes.
const WINDOW: u32 = 2;
/// How long time goes on when nothing waits for it.
const TIME: u32 = 4;

/// Telling the server what the user has read in one room. Time is counted from here.
struct ReadRoom(Instant);

#[derive(Clone, Copy, Debug)]
enum Reading {
    See,
    MarkRead,
    /// "Mark as Read" gets its turn at the network.
    ByHand,
    /// So does a batch that is not waiting.
    Batch(usize),
    /// The server has answered the request on the wire.
    Answered,
    Tick,
}

/// A request that went out.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sent {
    at: u32,
    /// The newest message it covers.
    up_to: u8,
    by_hand: bool,
}

#[derive(Clone, Debug, Default)]
struct Heard {
    reads: Reads,
    now: u32,
    /// The newest message the user has seen.
    seen: u8,
    /// Until when each of the batches under way waits.
    batches: Vec<u32>,
    marked: u8,
    /// Reads by hand that wait for their turn.
    by_hand: u8,
    /// A request is on the wire.
    sending: bool,
    sent: Vec<Sent>,
}

impl Heard {
    fn send(&mut self, up_to: u8, by_hand: bool) {
        self.sending = true;
        self.sent.push(Sent {
            at: self.now,
            up_to,
            by_hand,
        });
    }

    /// When the window of the last request ends.
    fn window_ends(&self) -> u32 {
        self.sent.last().map_or(0, |sent| sent.at + WINDOW)
    }
}

impl ReadRoom {
    /// The time after so many steps.
    fn at(&self, steps: u32) -> Instant {
        self.0 + READ_RECEIPT_WINDOW * steps / WINDOW
    }
}

fn message(number: u8) -> OwnedEventId {
    EventId::parse(format!("${number}")).unwrap()
}

impl Model for ReadRoom {
    type State = Heard;
    type Action = Reading;

    fn start(&self) -> Heard {
        Heard::default()
    }

    fn actions(&self, state: &Heard) -> Vec<Reading> {
        let mut actions = Vec::new();
        if state.seen < SEEN {
            actions.push(Reading::See);
        }
        if state.marked < BY_HAND {
            actions.push(Reading::MarkRead);
        }
        if state.sending {
            actions.push(Reading::Answered);
        } else {
            if state.by_hand > 0 {
                actions.push(Reading::ByHand);
            }
            let ready = (0..state.batches.len()).filter(|&i| state.batches[i] <= state.now);
            actions.extend(ready.map(Reading::Batch));
        }
        if state.now < TIME || state.batches.iter().any(|&until| until > state.now) {
            actions.push(Reading::Tick);
        }
        actions
    }

    fn must_happen(&self, action: &Reading) -> bool {
        !matches!(action, Reading::See | Reading::MarkRead)
    }

    fn apply(&self, state: &mut Heard, action: &Reading) {
        match *action {
            Reading::See => {
                state.seen += 1;
                if state.reads.enqueue(message(state.seen)) {
                    state.batches.push(state.now);
                }
            }
            Reading::MarkRead => {
                state.marked += 1;
                state.by_hand += 1;
            }
            Reading::ByHand => {
                state.by_hand -= 1;
                state.reads.take(self.at(state.now));
                state.send(state.seen, true);
            }
            Reading::Batch(index) => {
                state.batches.remove(index);
                match state.reads.batch(self.at(state.now)) {
                    Batch::Send(target) => {
                        let up_to = (1..=SEEN).find(|&number| message(number) == target);
                        state.send(up_to.unwrap(), false);
                    }
                    Batch::Wait(rest) => {
                        let step = READ_RECEIPT_WINDOW / WINDOW;
                        let steps = rest.as_millis().div_ceil(step.as_millis());
                        state.batches.push(state.now + steps as u32);
                    }
                    Batch::Done => {}
                }
            }
            Reading::Answered => state.sending = false,
            Reading::Tick => state.now += 1,
        }
        // Which of them came first makes no difference.
        state.batches.sort_unstable();
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "the server hears of the newest message that was read",
                "◇□ last(sent).up_to = seen",
                |_, s: &Heard| s.sent.last().map_or(0, |sent| sent.up_to) == s.seen,
            ),
            Rule::step(
                "what is read goes out at once if nothing has just gone out",
                "□ (batch ∧ pending ≠ ∅ ∧ now ≥ last(sent).at + window ⇒ last(sent′) = (now, seen))",
                |_, before: &Heard, action: &Reading, after: &Heard| {
                    !matches!(action, Reading::Batch(_))
                        || before.reads.pending.is_none()
                        || before.now < before.window_ends()
                        || after.sent.last()
                            == Some(&Sent {
                                at: before.now,
                                up_to: before.seen,
                                by_hand: false,
                            })
                },
            ),
            Rule::always(
                "no request follows another within the window, unless by hand",
                "□ ∀ i > 0: by_hand(sent[i]) ∨ sent[i].at ≥ sent[i-1].at + window",
                |_, s: &Heard| {
                    s.sent
                        .windows(2)
                        .all(|two| two[1].by_hand || two[1].at >= two[0].at + WINDOW)
                },
            ),
            Rule::always(
                "a batch waits only for the rest of the window",
                "□ ∀ b ∈ batches: until(b) ≤ max(now, last(sent).at + window)",
                |_, s: &Heard| {
                    let latest = s.now.max(s.window_ends());
                    s.batches.iter().all(|&until| until <= latest)
                },
            ),
            Rule::always(
                "the receipt never goes back",
                "□ ∀ i > 0: sent[i-1].up_to ≤ sent[i].up_to",
                |_, s: &Heard| s.sent.windows(2).all(|two| two[0].up_to <= two[1].up_to),
            ),
            Rule::possible(
                "messages read soon after one another share a request",
                "∃◇ ∃ i: ¬by_hand(sent[i]) ∧ sent[i].up_to > sent[i-1].up_to + 1",
                |_, s: &Heard| {
                    s.sent
                        .windows(2)
                        .any(|two| !two[1].by_hand && two[1].up_to > two[0].up_to + 1)
                },
            ),
        ]
    }
}

#[test]
fn the_server_hears_at_once_what_was_read_and_not_too_often() {
    check(&ReadRoom(Instant::now()));
}
