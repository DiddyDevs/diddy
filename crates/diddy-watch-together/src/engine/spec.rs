//! What must hold in a call that watches together, in every order in which clicks, messages and
//! memberships can come. The engines are the real ones, and they talk in the real wire format.

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::protocol::Playback;

mod segments;

const ROOM: &str = "!room:x";
const T0: u64 = 1_000_000;

/// A call, and how much its members may do in it.
struct Call {
    /// User and device of each engine.
    devices: &'static [(&'static str, &'static str)],
    /// The last of `devices` joins later, or never.
    late: bool,
    /// Nobody gets a message of the late one before the news that they joined. Nothing in Matrix
    /// promises that: they travel separately.
    news_first: bool,
    /// How often somebody starts, pauses or stops a video, all together.
    changes: u8,
    /// The first one may close the video for themselves.
    closes: bool,
}

/// A to-device message under way.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Letter {
    from: usize,
    to: usize,
    content: String,
}

#[derive(Clone, Debug)]
struct State {
    /// `None` until the device joins.
    engines: Vec<Option<Engine>>,
    /// Sorted: letters overtake each other, so their order means nothing.
    letters: Vec<Letter>,
    /// Those who have not noticed yet that the late one joined.
    unaware: Vec<usize>,
    changes: u8,
    /// Somebody was told that a person did what another one had done.
    misattributed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Start(usize),
    Pause(usize),
    Stop(usize),
    CloseForMe(usize),
    Join,
    /// This device learns that the late one joined.
    Notice(usize),
    /// By its place among the letters under way.
    Deliver(usize),
}

impl State {
    /// Time passes with every change, so an outdated position is a wrong one.
    fn now(&self) -> u64 {
        T0 + 1000 * u64::from(self.changes)
    }

    fn in_call(&self) -> impl Iterator<Item = &Engine> {
        self.engines.iter().flatten()
    }

    /// What `engine` takes for the shared video, with the position of this moment.
    fn view(&self, engine: &Engine) -> Option<(String, Playback, u64, f64)> {
        let shared = engine.session.shared()?;
        let position = expected_position(shared, self.now());
        Some((shared.session.clone(), shared.state, shared.seq, position))
    }
}

impl Call {
    fn device(&self, index: usize) -> CallDevice {
        let (user, device) = self.devices[index];
        CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        }
    }

    fn engine(&self, index: usize, participants: usize) -> Engine {
        let own = self.device(index);
        let participants = (0..participants).map(|i| self.device(i)).collect();
        let prefs = WatchPrefs::default();
        Engine::new(ROOM.into(), own.user_id, own.device_id, participants, prefs)
    }

    fn late_one(&self) -> usize {
        self.devices.len() - 1
    }

    fn post(&self, state: &mut State, from: usize, effects: Vec<Effect>) {
        for effect in effects {
            let Effect::Send { content, to } = effect else {
                continue;
            };
            for to in to {
                let to = (0..self.devices.len()).find(|&i| self.device(i) == to);
                state.letters.push(Letter {
                    from,
                    to: to.expect("a device of the call"),
                    content: content.to_string(),
                });
            }
        }
        state.letters.sort();
    }
}

impl Model for Call {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let present = self.devices.len() - usize::from(self.late);
        let mut state = State {
            engines: (0..self.devices.len())
                .map(|i| (i < present).then(|| self.engine(i, present)))
                .collect(),
            letters: Vec::new(),
            unaware: Vec::new(),
            changes: 0,
            misattributed: false,
        };
        // They ask each other for a video; nobody has one.
        for engine in state.engines.iter_mut().flatten() {
            engine.begin(T0);
        }
        state
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for (i, engine) in state.engines.iter().enumerate() {
            let Some(engine) = engine else {
                actions.push(Action::Join);
                continue;
            };
            if state.changes < self.changes {
                actions.push(Action::Start(i));
                if let Some(shared) = engine.session.visible() {
                    if shared.state == Playback::Playing {
                        actions.push(Action::Pause(i));
                    }
                    actions.push(Action::Stop(i));
                }
            }
            if self.closes && i == 0 && engine.session.visible().is_some() {
                actions.push(Action::CloseForMe(i));
            }
        }
        actions.extend(state.unaware.iter().map(|&i| Action::Notice(i)));
        let readable = |letter: &Letter| {
            !(self.news_first && letter.from == self.late_one())
                || !state.unaware.contains(&letter.to)
        };
        let letters = state.letters.iter().enumerate();
        actions.extend(
            letters
                .filter(|(_, letter)| readable(letter))
                .map(|(i, _)| Action::Deliver(i)),
        );
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Notice(_) | Action::Deliver(_))
    }

    fn apply(&self, state: &mut State, action: &Action) {
        if matches!(
            action,
            Action::Start(_) | Action::Pause(_) | Action::Stop(_)
        ) {
            state.changes += 1;
        }
        let now = state.now();
        let nth = usize::from(state.changes);
        let mut out = Vec::new();
        let from = match *action {
            Action::Join => {
                let late = self.late_one();
                let mut engine = self.engine(late, self.devices.len());
                out = engine.begin(now);
                state.engines[late] = Some(engine);
                state.unaware = (0..late).collect();
                late
            }
            Action::Notice(i) => {
                state.unaware.retain(|&other| other != i);
                let all = (0..self.devices.len()).map(|i| self.device(i)).collect();
                out = member(state, i).set_participants(all, now);
                i
            }
            Action::Deliver(i) => {
                let letter = state.letters.remove(i);
                let sender = self.device(letter.from).user_id;
                let incoming = Incoming::parse(&sender, &letter.content, ROOM);
                let incoming = incoming.expect("we understand our own messages");
                out = member(state, letter.to).on_incoming(incoming, now);
                letter.to
            }
            Action::Start(i) => {
                let video = VideoRef {
                    video_id: "dQw4w9WgXcQ".into(),
                    start: 0,
                };
                // Another session each time.
                out = member(state, i).start(&video, now, |_| nth);
                i
            }
            Action::Pause(i) => {
                let patch = SharedPatch::state(Playback::Paused);
                member(state, i).publish(patch, now, &mut out);
                i
            }
            Action::Stop(i) => {
                out = member(state, i).stop_for_everyone(now);
                i
            }
            Action::CloseForMe(i) => {
                out = member(state, i).close_for_me(now);
                i
            }
        };
        // The toasts of this step are looked at and then dropped: kept, they would only tell
        // otherwise equal states apart. So would the time of the request, which makes no
        // difference within the few seconds a model lasts.
        for engine in state.engines.iter_mut().flatten() {
            if let Some(asked) = &mut engine.requested_at {
                *asked = T0;
            }
            if let Some((toast, _)) = engine.toast.take()
                && let Notice::Did { user_id, .. } = toast.notice
            {
                let author = engine.session.shared().map(|shared| &shared.author.user_id);
                state.misattributed |= author != Some(&user_id);
            }
        }
        self.post(state, from, out);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        std::iter::once(everybody_agrees())
            .chain(other_rules())
            .collect()
    }

    fn describe(&self, state: &State, action: &Action) -> String {
        let name = |i: usize| self.devices[i].1;
        match *action {
            Action::Join => format!("{} joins the call", name(self.late_one())),
            Action::Notice(i) => {
                format!("{} learns that {} joined", name(i), name(self.late_one()))
            }
            Action::Deliver(i) => {
                let Letter { from, to, content } = &state.letters[i];
                let content: Value = serde_json::from_str(content).expect("JSON");
                let what = match content["session"].as_str() {
                    Some(session) => format!(
                        "video {} {} #{}",
                        &session[..1],
                        content["state"].as_str().unwrap_or_default(),
                        content["seq"]
                    ),
                    None => "the question what is on".into(),
                };
                format!("{} gets from {}: {what}", name(*to), name(*from))
            }
            Action::Start(i) | Action::Pause(i) | Action::Stop(i) | Action::CloseForMe(i) => {
                let action = format!("{action:?}");
                format!(
                    "{}: {}",
                    name(i),
                    action.split('(').next().unwrap_or_default()
                )
            }
        }
    }

    fn show(&self, state: &State) -> String {
        let shown = self.devices.iter().zip(&state.engines);
        let shown = shown.map(|((_, name), engine)| {
            let view = engine.as_ref().and_then(|engine| state.view(engine));
            match view {
                Some((session, playback, seq, position)) => format!(
                    "{name}: video {} {} #{seq} at {position} s",
                    &session[..1],
                    playback.as_str()
                ),
                None => format!("{name}: nothing"),
            }
        });
        shown.collect::<Vec<_>>().join(", ")
    }
}

fn member(state: &mut State, index: usize) -> &mut Engine {
    state.engines[index].as_mut().expect("is in the call")
}

/// `x_i` is `x` at the device `i` of the call; `shared` is the video with its state, number `seq`
/// and position.
fn everybody_agrees() -> Rule<Call> {
    Rule::settled(
        "everybody watches the same",
        "◇□ ∀ i, j ∈ call: shared_i = shared_j",
        |_, s: &State| {
            let mut views = s.in_call().map(|engine| s.view(engine));
            let first = views.next();
            views.all(|view| Some(&view) == first.as_ref())
        },
    )
}

fn other_rules() -> Vec<Rule<Call>> {
    vec![
        Rule::always(
            "nobody is said to have done what they did not do",
            "□ ∀ i: toast_i = did(u, _) ⇒ u = user(author(shared_i))",
            |_, s: &State| !s.misattributed,
        ),
        Rule::step(
            "nobody goes back to an older state",
            "□ ∀ i: seq′_i ≥ seq_i",
            |_, before: &State, _, after: &State| {
                let seq = |engine: &Option<Engine>| {
                    engine.as_ref()?.session.shared().map(|shared| shared.seq)
                };
                let pairs = before.engines.iter().zip(&after.engines);
                pairs.into_iter().all(|(old, new)| seq(new) >= seq(old))
            },
        ),
        Rule::step(
            "pausing and stopping keep the place in the video",
            "□ (a ∈ {pause(i), stop(i)} ⇒ position′_i = position_i)",
            |_, before: &State, action, after: &State| {
                let (Action::Pause(i) | Action::Stop(i)) = *action else {
                    return true;
                };
                // Both at the moment of the click: until then the video ran.
                let place = |state: &State| {
                    let shared = state.engines[i].as_ref()?.session.shared()?;
                    Some(expected_position(shared, after.now()))
                };
                place(before) == place(after)
            },
        ),
        Rule::always(
            "the player shows what is on",
            "□ ∀ i: player_i = (running(shared_i) ∧ shared_i ≠ closed_i ? shared_i : ∅)",
            |_, s: &State| {
                s.in_call().all(|engine| {
                    let on = engine.session.shared().filter(|shared| {
                        shared.is_running()
                            && engine.session.closed_session() != Some(&shared.session)
                    });
                    engine.loaded.as_ref() == on.map(|shared| &shared.session)
                })
            },
        ),
        Rule::step(
            "only you reopen what you closed",
            "□ ∀ i: closed_i ≠ ∅ ∧ closed′_i ≠ closed_i ⇒ a ∈ {start(i), close(i)}",
            |_, before: &State, action, after: &State| {
                let mut pairs = before.engines.iter().zip(&after.engines).enumerate();
                pairs.all(|(i, (old, new))| {
                    let (Some(old), Some(new)) = (old, new) else {
                        return true;
                    };
                    let closed = old.session.closed_session();
                    closed.is_none()
                        || closed == new.session.closed_session()
                        || [Action::Start(i), Action::CloseForMe(i)].contains(action)
                })
            },
        ),
        Rule::possible(
            "two change it at the same time",
            "∃◇ ∃ i ≠ j: seq_i = seq_j ∧ shared_i ≠ shared_j",
            |_, s: &State| {
                let views: Vec<_> = s.in_call().filter_map(|engine| s.view(engine)).collect();
                views
                    .iter()
                    .any(|a| views.iter().any(|b| a.2 == b.2 && a != b))
            },
        ),
    ]
}

#[test]
fn three_people_in_a_call() {
    check(&Call {
        devices: &[("@a:x", "A"), ("@b:x", "B"), ("@c:x", "C")],
        late: false,
        news_first: true,
        changes: 3,
        closes: false,
    });
}

#[test]
fn one_closes_the_video_for_themselves() {
    check(&Call {
        devices: &[("@a:x", "A"), ("@b:x", "B")],
        late: false,
        news_first: true,
        changes: 4,
        closes: true,
    });
}

/// The newcomer hears of a change from those who are there, and of another one from its author.
#[test]
fn one_joins_later() {
    check(&Call {
        devices: &[("@a:x", "A"), ("@c:x", "C"), ("@b:x", "B")],
        late: true,
        news_first: true,
        changes: 2,
        closes: false,
    });
}

#[test]
fn a_message_overtakes_the_news_that_its_sender_joined() {
    check(&Call {
        devices: &[("@a:x", "A"), ("@b:x", "B")],
        late: true,
        news_first: false,
        changes: 2,
        closes: false,
    });
}

#[test]
fn one_person_with_two_devices() {
    check(&Call {
        devices: &[("@a:x", "LAPTOP"), ("@a:x", "PHONE"), ("@b:x", "B")],
        late: false,
        news_first: true,
        changes: 2,
        closes: false,
    });
}
