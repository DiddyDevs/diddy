//! The process without a window ends when it should and finishes what it began, in every order in
//! which clients come and go, commands take their time, several clients ask it to stop, timers run
//! out and the desktop app starts.

use diddy_spec::{Model, Rule, check};

use super::*;

/// How often somebody connects.
const VISITS: u8 = 3;
/// How many commands there are.
const COMMANDS: u8 = 2;
/// How often somebody asks it to stop.
const STOPS: u8 = 2;

struct Process;

#[derive(Clone, Debug)]
struct State {
    life: Life,
    visits: u8,
    connected: u8,
    commands: u8,
    /// Commands that were not refused.
    begun: u8,
    stops: u8,
    /// Commands, refused ones too, and stops whose answer is not written yet.
    unanswered: u8,
    /// The timers that run.
    timers: Vec<u32>,
    app_wants_it: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Connect,
    Disconnect,
    Command,
    Stop,
    /// An answer is written, or its client is gone.
    Answer,
    Timer(u32),
    AppStarts,
}

impl State {
    fn start_timer(&mut self) {
        if let Some(timer) = self.life.idle_timer()
            && !self.timers.contains(&timer)
        {
            self.timers.push(timer);
        }
    }
}

impl Model for Process {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let mut state = State {
            life: Life::default(),
            visits: 0,
            connected: 0,
            commands: 0,
            begun: 0,
            stops: 0,
            unanswered: 0,
            timers: Vec::new(),
            app_wants_it: false,
        };
        // As it starts, before the one who started it connects.
        state.start_timer();
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        if s.life.is_over() {
            return Vec::new();
        }
        let mut actions: Vec<Action> = s.timers.iter().map(|t| Action::Timer(*t)).collect();
        actions.extend((s.visits < VISITS).then_some(Action::Connect));
        actions.extend((s.connected > 0).then_some(Action::Disconnect));
        actions.extend((s.connected > 0 && s.commands < COMMANDS).then_some(Action::Command));
        actions.extend((s.connected > 0 && s.stops < STOPS).then_some(Action::Stop));
        actions.extend((s.unanswered > 0).then_some(Action::Answer));
        actions.extend((!s.app_wants_it).then_some(Action::AppStarts));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer | Action::Timer(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Connect => {
                s.visits += 1;
                s.connected += u8::from(s.life.connect());
            }
            Action::Disconnect => {
                s.connected -= 1;
                s.life.disconnect();
            }
            Action::Command => {
                s.commands += 1;
                s.unanswered += 1;
                s.begun += u8::from(s.life.begin());
            }
            Action::Stop => {
                s.stops += 1;
                s.unanswered += 1;
                s.life.begin();
                s.life.leave();
            }
            Action::Answer => {
                s.unanswered -= 1;
                s.life.finish();
            }
            Action::Timer(timer) => {
                s.timers.retain(|running| *running != timer);
                s.life.idle_over(timer);
            }
            Action::AppStarts => {
                s.app_wants_it = true;
                s.life.leave();
            }
        }
        s.start_timer();
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "every request is answered before the end",
                "□ (over ⇒ unanswered = 0)",
                |_, s: &State| !s.life.is_over() || s.unanswered == 0,
            ),
            Rule::step(
                "a timer ends it only while nobody needs it",
                "□ (timer ∧ leaving′ ∧ ¬leaving ⇒ connected = 0 ∧ unanswered = 0)",
                |_, before: &State, action, after: &State| {
                    let ends = !before.life.is_leaving() && after.life.is_leaving();
                    !matches!(action, Action::Timer(_))
                        || !ends
                        || (before.connected == 0 && before.unanswered == 0)
                },
            ),
            Rule::step(
                "a visit starts the time over",
                "□ (timer ∧ leaving′ ⇒ no newer timer runs)",
                |_, before: &State, action, after: &State| {
                    let Action::Timer(timer) = *action else {
                        return true;
                    };
                    before.life.is_leaving()
                        || !after.life.is_leaving()
                        || before.timers.iter().all(|other| *other <= timer)
                },
            ),
            Rule::step(
                "nothing begins once it is leaving",
                "□ (command ∧ leaving ⇒ begun′ = begun)",
                |_, before: &State, action, after: &State| {
                    *action != Action::Command
                        || !before.life.is_leaving()
                        || after.begun == before.begun
                },
            ),
            Rule::settled(
                "it makes room for the app",
                "◇□ (app wants it ⇒ over)",
                |_, s: &State| !s.app_wants_it || s.life.is_over(),
            ),
            Rule::settled(
                "it stops when asked to",
                "◇□ (stops > 0 ⇒ over)",
                |_, s: &State| s.stops == 0 || s.life.is_over(),
            ),
            Rule::settled(
                "it does not stay for nobody",
                "◇□ (connected = 0 ⇒ over)",
                |_, s: &State| s.connected > 0 || s.life.is_over(),
            ),
            Rule::possible(
                "the app comes while a command runs",
                "∃◇ (app wants it ∧ unanswered > 0)",
                |_, s: &State| s.app_wants_it && s.unanswered > 0,
            ),
            Rule::possible(
                "several ask it to stop at once",
                "∃◇ (commands = 0 ∧ unanswered > 1)",
                |_, s: &State| s.commands == 0 && s.unanswered > 1,
            ),
        ]
    }
}

#[test]
fn it_ends_when_nobody_needs_it_in_every_order() {
    check(&Process);
}
