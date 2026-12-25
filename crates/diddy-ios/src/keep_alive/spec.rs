//! The silence in the background, in every order in which the app comes and goes, calls start and
//! end, iOS stops the sound with or without a word, starts fail and timers fire.

use diddy_spec::{Model, Rule, check};

use super::*;

const TROUBLES: u8 = 3;
const TURNS: u8 = 5;

struct Phone;

#[derive(Clone, Debug, Default)]
struct State {
    silence: KeepAlive,
    playing: bool,
    /// Something keeps the sound from starting, until it is over.
    blocked: bool,
    /// A start whose outcome is on its way.
    starting: bool,
    /// 1 for the timer that was set last, 0 for those before it that still fire.
    timers: Vec<u32>,
    wanted: bool,
    background: bool,
    in_use: bool,
    turns: u8,
    troubles: u8,
    /// A stop let go of the sound while a call needed it.
    took_from_call: bool,
    recovered: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Want(bool),
    Background(bool),
    Use(bool),
    /// The sound stops without a word.
    Die,
    Interrupt,
    /// The interruption is over; iOS may keep that to itself.
    Unblock {
        told: bool,
    },
    Outcome,
    Fire(u32),
    /// The same, for the timer that finds the silence playing.
    Check(u32),
}

fn feed(s: &mut State, event: Event) {
    let order = s.silence.on(event, s.playing);
    match order {
        Some(Order::Play) => s.starting = true,
        Some(Order::Stop { release }) => {
            s.playing = false;
            s.starting = false;
            s.took_from_call |= release && s.in_use;
        }
        Some(Order::Wait { timer, .. }) => s.timers.push(timer),
        None => {}
    }
    // All that matters of a number is whether it is the last one. Counted on, no state would ever
    // come back.
    let last = s.silence.timer;
    let (current, older) = (
        s.timers.contains(&last),
        s.timers.iter().any(|it| *it != last),
    );
    s.silence.timer = 1;
    s.timers.clear();
    s.timers.extend(older.then_some(0));
    s.timers.extend(current.then_some(1));
}

impl State {
    fn due(&self) -> bool {
        self.wanted && self.background && !self.in_use
    }
}

impl Model for Phone {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.turns < TURNS {
            actions.push(Action::Want(!s.wanted));
            actions.push(Action::Background(!s.background));
            actions.push(Action::Use(!s.in_use));
        }
        if s.troubles < TROUBLES {
            if s.playing {
                actions.push(Action::Die);
            }
            if !s.blocked {
                actions.push(Action::Interrupt);
            }
        }
        if s.blocked {
            actions.extend([true, false].map(|told| Action::Unblock { told }));
        }
        if s.starting {
            actions.push(Action::Outcome);
        }
        // While the silence plays its timer only looks after it, for ever; that settles nothing.
        let looks_after = s.playing && s.due();
        actions.extend(s.timers.iter().map(|&timer| {
            if looks_after && timer == s.silence.timer {
                Action::Check(timer)
            } else {
                Action::Fire(timer)
            }
        }));
        // A start that fails while the sound is blocked is retried until it is free.
        if s.blocked {
            actions.retain(
                |action| !matches!(action, Action::Fire(timer) if *timer == s.silence.timer),
            );
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Unblock { .. } | Action::Outcome | Action::Fire(_)
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Want(wanted) => {
                s.turns += 1;
                s.wanted = wanted;
                feed(s, Event::Wanted(wanted));
            }
            Action::Background(background) => {
                s.turns += 1;
                s.background = background;
                feed(s, Event::Background(background));
            }
            Action::Use(in_use) => {
                s.turns += 1;
                s.in_use = in_use;
                feed(s, Event::InUse(in_use));
            }
            Action::Die => {
                s.troubles += 1;
                s.playing = false;
            }
            Action::Interrupt => {
                s.troubles += 1;
                s.playing = false;
                s.blocked = true;
                feed(s, Event::Interrupted);
            }
            Action::Unblock { told } => {
                s.blocked = false;
                if told {
                    feed(s, Event::Changed);
                }
            }
            Action::Outcome => {
                s.starting = false;
                s.playing = !s.blocked;
                s.recovered |= s.playing && s.troubles > 0;
                feed(s, Event::Started(s.playing));
            }
            Action::Fire(timer) | Action::Check(timer) => {
                s.timers.retain(|other| *other != timer);
                feed(s, Event::Timer(timer));
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "nothing plays in front, in a call or against the user's will",
                "□ (playing ⇒ wanted ∧ background ∧ ¬in_use)",
                |_, s: &State| !s.playing || s.due(),
            ),
            Rule::always(
                "a call keeps the sound",
                "□ ¬took_from_call",
                |_, s: &State| !s.took_from_call,
            ),
            Rule::settled(
                "whatever stops the silence, it plays again",
                "◇□ (wanted ∧ background ∧ ¬in_use ⇒ playing)",
                |_, s: &State| !s.due() || s.playing,
            ),
            Rule::possible(
                "the silence comes back after a phone call",
                "∃◇ recovered",
                |_, s: &State| s.recovered,
            ),
        ]
    }
}

#[test]
fn the_silence_plays_when_it_has_to_and_only_then() {
    check(&Phone);
}
