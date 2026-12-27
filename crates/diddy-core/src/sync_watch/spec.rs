//! When a silent sync is started afresh, in every order of answers, steps of time and dying
//! connections; and what a wake leads to, in every order in which the network, the sync and the
//! server's answers can come back.

use diddy_spec::{Model, Rule, check};

use super::*;

struct Listener;

#[derive(Clone, Debug)]
struct Sync {
    silence: Silence,
    /// The connection is gone: no answer comes until the sync is started afresh.
    dead: bool,
    /// [`TICK`]s since the first answer and the last one, up to [`SILENT`].
    since_first: Option<u32>,
    since_last: u32,
    /// It has answered [`SILENT`] or more after the first answer.
    worked: bool,
    /// [`TICK`]s since it was started afresh, up to [`REST`], and how often that was.
    since_restart: Option<u32>,
    restarts: u8,
}

#[derive(Clone, Debug)]
enum Event {
    Answer,
    Dies,
    /// Somebody else starts it afresh.
    Begins,
    /// Time passes, while the connection works and while it does not.
    Tick,
    DeadTick,
}

impl Sync {
    fn begins(&mut self) {
        (self.dead, self.worked) = (false, false);
        (self.since_first, self.since_last) = (None, 0);
    }
}

impl Model for Listener {
    type State = Sync;
    type Action = Event;

    fn start(&self) -> Sync {
        Sync {
            silence: Silence::default(),
            dead: false,
            since_first: None,
            since_last: 0,
            worked: false,
            since_restart: None,
            restarts: 0,
        }
    }

    fn actions(&self, state: &Sync) -> Vec<Event> {
        if state.restarts == 2 {
            return Vec::new();
        }
        let mut actions = vec![Event::Begins];
        if !state.dead {
            actions.extend([Event::Answer, Event::Dies, Event::Tick]);
        } else if state.silence.works {
            // Otherwise it is left to the SDK.
            actions.push(Event::DeadTick);
        }
        actions
    }

    fn must_happen(&self, action: &Event) -> bool {
        matches!(action, Event::DeadTick)
    }

    fn apply(&self, state: &mut Sync, action: &Event) {
        match action {
            Event::Answer => {
                state.silence.answered();
                let since_first = *state.since_first.get_or_insert(0);
                state.worked |= since_first == SILENT;
                state.since_last = 0;
            }
            Event::Dies => state.dead = true,
            Event::Begins => {
                state.silence.began();
                state.begins();
            }
            Event::Tick | Event::DeadTick => {
                let later = |ticks: u32, most: u32| (ticks + 1).min(most);
                state.since_first = state.since_first.map(|ticks| later(ticks, SILENT));
                state.since_last = later(state.since_last, SILENT);
                state.since_restart = state.since_restart.map(|ticks| later(ticks, REST));
                if state.silence.tick() {
                    state.begins();
                    state.since_restart = Some(0);
                    state.restarts += 1;
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a sync that answers is left alone",
                "□ (restart ⇒ since_last + 1 ≥ SILENT)",
                |_, before: &Sync, _, after: &Sync| {
                    after.restarts == before.restarts || before.since_last + 1 >= SILENT
                },
            ),
            Rule::step(
                "only a sync that has worked for a while is started afresh",
                "□ (restart ⇒ worked)",
                |_, before: &Sync, _, after: &Sync| {
                    after.restarts == before.restarts || before.worked
                },
            ),
            Rule::step(
                "it is not started afresh again and again",
                "□ (restart ⇒ since_restart = ∅ ∨ since_restart + 1 ≥ REST)",
                |_, before: &Sync, _, after: &Sync| {
                    after.restarts == before.restarts
                        || before.since_restart.is_none_or(|ticks| ticks + 1 >= REST)
                },
            ),
            Rule::settled(
                "a sync that worked does not stay dead",
                "◇□ ¬(dead ∧ worked)",
                |_, s: &Sync| !(s.dead && s.worked),
            ),
            Rule::possible(
                "it can be started afresh twice",
                "∃◇ restarts = 2",
                |_, s: &Sync| s.restarts == 2,
            ),
        ]
    }
}

#[test]
fn a_dead_sync_is_started_afresh_and_a_living_one_left_alone() {
    check(&Listener);
}

/// How often the device wakes up.
const WAKES: u8 = 2;
/// How many knocks can be under way at a time.
const UNDER_WAY: usize = 2;

struct Return;

#[derive(Clone, Debug)]
struct Home {
    knocks: Knocks,
    /// The network is there.
    up: bool,
    /// The sync says that it runs. Otherwise it has failed, and the SDK waits before it tries
    /// again.
    running: bool,
    /// It waits for a connection that it asked for while the network was not there.
    hangs: bool,
    /// It got an answer since the wake.
    answered: bool,
    /// Whether there was a knock since the wake.
    knocked: bool,
    /// The knocks that nobody has answered yet: whether each is said to be the first after the
    /// wake, and whether it is.
    under_way: Vec<(bool, bool)>,
    /// The server has answered a knock since the wake.
    heard: bool,
    /// [`KNOCK`]s since the network is back, up to [`PATIENCE`].
    up_for: u32,
    /// How often the sync was started afresh since the wake, apart from the wake itself.
    restarts: u8,
    wakes: u8,
}

#[derive(Clone, Debug)]
enum Step {
    Wake,
    NetworkUp,
    /// The sync finds no network.
    SyncFails,
    /// The SDK tries again by itself.
    SyncRetries,
    SyncAnswers,
    /// It gets its connection after all.
    SyncGetsThrough,
    Tick,
    /// One of those under way.
    KnockAnswered(usize),
    KnockFails,
}

impl Home {
    fn start_sync(&mut self) {
        (self.running, self.hangs) = (true, !self.up);
    }

    fn act(&mut self, act: Option<Act>) {
        match act {
            Some(Act::Knock { first }) => {
                self.under_way.push((first, !self.knocked));
                self.knocked = true;
            }
            Some(Act::Restart) => {
                self.restarts = (self.restarts + 1).min(2);
                self.start_sync();
            }
            None => {}
        }
    }

    fn waits(&self) -> bool {
        !matches!(self.knocks, Knocks::Off)
    }
}

impl Model for Return {
    type State = Home;
    type Action = Step;

    fn start(&self) -> Home {
        Home {
            knocks: Knocks::default(),
            up: false,
            running: true,
            hangs: true,
            answered: false,
            knocked: false,
            under_way: Vec::new(),
            heard: false,
            up_for: 0,
            restarts: 0,
            wakes: 0,
        }
    }

    fn actions(&self, state: &Home) -> Vec<Step> {
        let mut actions = Vec::new();
        if state.wakes < WAKES {
            actions.push(Step::Wake);
        }
        if state.waits() && state.under_way.len() < UNDER_WAY {
            actions.push(Step::Tick);
        }
        if state.up {
            if !state.running {
                actions.push(Step::SyncRetries);
            } else if state.hangs {
                actions.push(Step::SyncGetsThrough);
            } else if !state.answered {
                actions.push(Step::SyncAnswers);
            }
            actions.extend((0..state.under_way.len()).map(Step::KnockAnswered));
        } else {
            actions.push(Step::NetworkUp);
            if state.running {
                actions.push(Step::SyncFails);
            }
            if !state.under_way.is_empty() {
                actions.push(Step::KnockFails);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Step) -> bool {
        matches!(
            action,
            Step::Tick | Step::KnockAnswered(_) | Step::SyncAnswers
        )
    }

    fn apply(&self, state: &mut Home, action: &Step) {
        match action {
            Step::Wake => {
                state.wakes += 1;
                (state.answered, state.knocked, state.heard) = (false, false, false);
                state.restarts = 0;
                state.under_way.clear();
                state.start_sync();
                state.knocks.woke();
            }
            Step::NetworkUp => state.up = true,
            Step::SyncFails => (state.running, state.hangs) = (false, false),
            Step::SyncRetries => state.start_sync(),
            Step::SyncGetsThrough => state.hangs = false,
            Step::SyncAnswers => {
                state.answered = true;
                state.knocks.answered();
            }
            Step::Tick => {
                if state.up {
                    state.up_for = (state.up_for + 1).min(PATIENCE);
                }
                let act = state.knocks.tick(state.running);
                state.act(act);
            }
            Step::KnockAnswered(index) => {
                let (first, is_first) = state.under_way.remove(*index);
                state.heard = true;
                // That was sent together with the sync's own request, which gets through as well.
                state.hangs &= !is_first;
                let act = state.knocks.reached(first, state.running);
                state.act(act);
            }
            Step::KnockFails => {
                state.under_way.remove(0);
            }
        }
        if !state.waits() {
            state.under_way.clear();
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a wake starts the sync afresh once more at most",
                "□ restarts ≤ 1",
                |_, s: &Home| s.restarts <= 1,
            ),
            Rule::step(
                "a sync that got through is left alone",
                "□ (restart ⇒ ¬answered)",
                |_, before: &Home, _, after: &Home| {
                    after.restarts <= before.restarts || !before.answered
                },
            ),
            Rule::step(
                "a sync that runs gets time to answer once the network is there",
                "□ (restart ∧ running ⇒ up_for ≥ PATIENCE)",
                |_, before: &Home, _, after: &Home| {
                    after.restarts <= before.restarts || !before.running || after.up_for >= PATIENCE
                },
            ),
            Rule::settled(
                "once the server has answered a knock the sync gets through",
                "◇□ (heard ⇒ answered)",
                |_, s: &Home| !s.heard || s.answered,
            ),
            Rule::settled(
                "it stops asking in the end",
                "◇□ (up ⇒ knocks = off)",
                |_, s: &Home| !s.up || !s.waits(),
            ),
            Rule::possible(
                "a sync that hangs is started afresh",
                "∃◇ (restart ∧ running)",
                |_, s: &Home| s.restarts == 1 && s.up_for == PATIENCE,
            ),
        ]
    }
}

#[test]
fn after_a_wake_the_sync_starts_once_the_network_is_there() {
    check(&Return);
}
