//! When the microphone is open with push to talk, in every order in which the key, the deafen
//! button, the release timers and the requests to the call can come.

use diddy_spec::{Model, Rule, check};

use super::*;

const DELAY_MS: u16 = 200;

struct Talking {
    /// How often the key goes down or up or the deafen button is pressed.
    clicks: u8,
    /// Two requests to the call can overtake each other: each is a task of its own.
    overtaking: bool,
    rules: fn() -> Vec<Rule<Talking>>,
}

#[derive(Clone, Debug, Default)]
struct State {
    ptt: PushToTalk,
    clicks: u8,
    window: bool,
    system: bool,
    deafened: bool,
    /// The timers that run: which one it is, and the generation it was given.
    timers: Vec<(u8, u64)>,
    started: u8,
    /// The timer started when the key was let go of last, unless it was pressed again since.
    last_release: Option<u8>,
    /// Requests to the call that are under way (`muted`).
    requests: Vec<bool>,
    last_sent: Option<bool>,
    /// Whether the call has the microphone open.
    call_open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Down(Source),
    Up(Source),
    Deafen(bool),
    /// By its place among the timers.
    Timer(usize),
    /// The call carries out a request and reports its state; `late` if [`MIC_RESEND`] has passed
    /// since the last request.
    Call {
        request: usize,
        late: bool,
    },
}

impl State {
    fn wanted(&self) -> bool {
        (self.window || self.system) && !self.deafened
    }

    /// What `push_to_talk.rs` does with a step.
    fn carry_out(&mut self, step: Step) {
        match step {
            Step::Nothing => {}
            Step::Open => self.send(false),
            Step::Close => self.send(true),
            Step::CloseAfter { generation, delay } => {
                assert_eq!(delay, release_delay(DELAY_MS));
                self.started += 1;
                self.timers.push((self.started, generation));
                self.last_release = Some(self.started);
            }
        }
    }

    fn send(&mut self, muted: bool) {
        self.requests.push(muted);
        self.last_sent = Some(muted);
    }
}

impl Model for Talking {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        // A call starts closed.
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.clicks < self.clicks {
            for (source, down) in [(Source::Window, s.window), (Source::System, s.system)] {
                actions.push(if down {
                    Action::Up(source)
                } else {
                    Action::Down(source)
                });
            }
            actions.push(Action::Deafen(!s.deafened));
        }
        actions.extend((0..s.timers.len()).map(Action::Timer));
        let next = if self.overtaking {
            s.requests.len()
        } else {
            s.requests.len().min(1)
        };
        actions.extend(
            (0..next).flat_map(|request| [false, true].map(|late| Action::Call { request, late })),
        );
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Timer(_) | Action::Call { .. })
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.clicks += u8::from(!self.must_happen(action));
        let step = match *action {
            Action::Down(source) | Action::Up(source) => {
                let down = matches!(action, Action::Down(_));
                match source {
                    Source::Window => s.window = down,
                    Source::System => s.system = down,
                }
                s.ptt.set_held(source, down, DELAY_MS)
            }
            Action::Deafen(deafened) => {
                s.deafened = deafened;
                s.ptt.set_full_muted(deafened, DELAY_MS)
            }
            Action::Timer(index) => {
                let (_, generation) = s.timers.remove(index);
                s.ptt.release_elapsed(generation)
            }
            Action::Call { request, late } => {
                let muted = s.requests.remove(request);
                s.call_open = !muted;
                // The report runs `sync`, which may ask again.
                let since = if late { MIC_RESEND } else { Duration::ZERO };
                let wanted = !s.ptt.is_open();
                if should_send_mic(wanted, muted, s.last_sent, Some(since)) {
                    s.send(wanted);
                }
                Step::Nothing
            }
        };
        if s.wanted() {
            s.last_release = None;
        }
        s.carry_out(step);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        (self.rules)()
    }

    fn describe(&self, s: &State, action: &Action) -> String {
        match *action {
            Action::Call { request, late } => {
                let muted = s.requests[request];
                format!("the call hears muted = {muted} (late = {late})")
            }
            action => format!("{action:?}"),
        }
    }
}

/// `held` is a key down in the window or the system, `open` what push to talk wants, `call` what
/// the call does.
fn opens_at_once() -> Rule<Talking> {
    Rule::always(
        "the microphone is open while the key is held",
        "□ (held ∧ ¬deaf ⇒ open)",
        |_, s: &State| !s.wanted() || s.ptt.is_open(),
    )
}

fn deaf_is_closed() -> Rule<Talking> {
    Rule::always(
        "it is closed while deafened",
        "□ (deaf ⇒ ¬open)",
        |_, s: &State| !s.deafened || !s.ptt.is_open(),
    )
}

fn full_delay() -> Rule<Talking> {
    Rule::step(
        "letting go keeps it open for the whole delay",
        "□ (open ∧ ¬open′ ⇒ a = deafen ∨ a = timer(last release))",
        |_, before: &State, action, after: &State| {
            !(before.ptt.is_open() && !after.ptt.is_open())
                || match *action {
                    Action::Deafen(on) => on,
                    Action::Timer(index) => before.last_release == Some(before.timers[index].0),
                    _ => false,
                }
        },
    )
}

fn only_the_key_opens() -> Rule<Talking> {
    Rule::settled(
        "in the end it is open only for the key",
        "◇□ (open ⇔ held ∧ ¬deaf)",
        |_, s: &State| s.ptt.is_open() == s.wanted(),
    )
}

fn call_follows() -> Rule<Talking> {
    Rule::settled(
        "the call has the microphone as push to talk wants it",
        "◇□ (call = open)",
        |_, s: &State| s.call_open == s.ptt.is_open(),
    )
}

fn pressed_again_in_time() -> Rule<Talking> {
    Rule::possible(
        "two release timers can run at once",
        "∃◇ |timers| ≥ 2",
        |_, s: &State| s.timers.len() >= 2,
    )
}

#[test]
fn requests_arrive_in_order() {
    check(&Talking {
        clicks: 6,
        overtaking: false,
        rules: || {
            vec![
                opens_at_once(),
                deaf_is_closed(),
                full_delay(),
                only_the_key_opens(),
                call_follows(),
                pressed_again_in_time(),
            ]
        },
    });
}

#[test]
fn requests_overtake_each_other() {
    check(&Talking {
        clicks: 4,
        overtaking: true,
        rules: || vec![call_follows().known_gap("the call can hear an older request last")],
    });
}
