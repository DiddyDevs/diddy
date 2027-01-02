//! Somebody mutes, deafens and talks while others come and go, in every order. What the
//! microphone and the actor tell each other arrives later, each way in the order it was sent.

use std::collections::VecDeque;

use diddy_spec::{Model, Rule, check};

use super::*;

/// How often the switches are used, somebody comes or goes, speaks, and a minute passes.
const SWITCHES: u8 = 3;
const COMINGS: u8 = 2;
const TALKS: u8 = 3;
const MINUTES: u8 = 1;

struct Call {
    now: Instant,
}

#[derive(Clone, Copy, Debug)]
enum ToMicrophone {
    Mute(bool, u64),
    Deafen(bool),
    Reminded,
}

#[derive(Clone, Debug)]
struct State {
    local: LocalFlags,
    agent: CallAudio,
    company: bool,
    reminder: Reminder,
    talk: MutedTalk,
    mic_muted: bool,
    mic_deafened: bool,
    commands: VecDeque<ToMicrophone>,
    /// The speech under way to the actor, with the uses of the switches when it was spoken.
    heard: VecDeque<(u64, u8)>,
    switched: u8,
    came: u8,
    talked: u8,
    minutes: u8,
    /// A reminder went up since the microphone was last muted or unmuted.
    reminded: bool,
    /// Somebody spoke to nobody.
    spoke_alone: bool,
    reminders: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Mute,
    Deafen,
    Mask,
    ComeOrGo,
    Talk,
    MinutePasses,
    Command,
    Speech,
    TimerFires,
}

impl State {
    fn own_mute(&self) -> bool {
        self.local.muted && !self.local.deafened && !self.agent.muted
    }

    /// What the actor does after any switch.
    fn switch(&mut self) {
        self.switched += 1;
        let number = self.reminder.switched(&self.local, self.agent);
        let muted = self.local.muted || self.agent.muted;
        self.commands.push_back(ToMicrophone::Mute(muted, number));
        self.commands
            .push_back(ToMicrophone::Deafen(self.local.deafened));
    }
}

impl Model for Call {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            local: LocalFlags {
                muted: true,
                deafened: false,
            },
            agent: CallAudio::default(),
            company: false,
            reminder: Reminder::default(),
            talk: MutedTalk::default(),
            mic_muted: true,
            mic_deafened: false,
            commands: VecDeque::new(),
            heard: VecDeque::new(),
            switched: 0,
            came: 0,
            talked: 0,
            minutes: 0,
            reminded: false,
            spoke_alone: false,
            reminders: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.switched < SWITCHES {
            actions.extend([Action::Mute, Action::Deafen, Action::Mask]);
        }
        if s.came < COMINGS {
            actions.push(Action::ComeOrGo);
        }
        if s.mic_muted && s.talked < TALKS {
            actions.push(Action::Talk);
        }
        if s.mic_muted && s.minutes < MINUTES {
            actions.push(Action::MinutePasses);
        }
        if !s.commands.is_empty() {
            actions.push(Action::Command);
        }
        if !s.heard.is_empty() {
            actions.push(Action::Speech);
        }
        if s.reminder.until().is_some() {
            actions.push(Action::TimerFires);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Command | Action::Speech | Action::TimerFires
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Mute => {
                s.local.muted = !s.local.muted;
                s.switch();
            }
            Action::Deafen => {
                s.local.deafened = !s.local.deafened;
                s.switch();
            }
            Action::Mask => {
                s.agent.muted = !s.agent.muted;
                s.switch();
            }
            Action::ComeOrGo => {
                s.came += 1;
                s.company = !s.company;
            }
            Action::Talk => {
                s.talked += 1;
                for _ in 0..GRACE + u16::from(ENOUGH) {
                    if let Some(number) = s.talk.frame(!s.mic_deafened, 1000.0, || 1.0) {
                        s.heard.push_back((number, s.switched));
                        break;
                    }
                }
            }
            Action::MinutePasses => {
                s.minutes += 1;
                for _ in 0..REST {
                    s.talk.frame(!s.mic_deafened, 0.0, || 0.0);
                }
            }
            Action::Command => match s.commands.pop_front() {
                Some(ToMicrophone::Mute(muted, number)) => {
                    let changed = muted != s.mic_muted;
                    s.talk.switched(number, changed);
                    s.mic_muted = muted;
                    s.reminded &= !changed;
                }
                Some(ToMicrophone::Deafen(deafened)) => s.mic_deafened = deafened,
                Some(ToMicrophone::Reminded) => s.talk.reminded(),
                None => {}
            },
            Action::Speech => {
                let Some((number, _)) = s.heard.pop_front() else {
                    return;
                };
                s.spoke_alone |= !s.company;
                if s.reminder
                    .heard(number, &s.local, s.agent, s.company, self.now)
                {
                    s.reminded = true;
                    s.reminders = (s.reminders + 1).min(2);
                    s.commands.push_back(ToMicrophone::Reminded);
                }
            }
            Action::TimerFires => s.reminder.expire(),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a reminder shows only while one muted oneself",
                "□ (shows ⇒ muted ∧ ¬deafened ∧ ¬mask)",
                |_, s: &State| s.reminder.until().is_none() || s.own_mute(),
            ),
            Rule::step(
                "a reminder is for speech since the last switch",
                "□ (speech ∧ reminds′ ⇒ switched(speech) = switched)",
                |_, before: &State, action: &Action, after: &State| {
                    *action != Action::Speech
                        || after.reminders == before.reminders
                        || before.heard.front().map(|heard| heard.1) == Some(before.switched)
                },
            ),
            Rule::always(
                "the microphone rests for a minute only after a reminder",
                "□ (rest > grace ⇒ reminded)",
                |_, s: &State| s.talk.rest <= GRACE || s.reminded,
            ),
            Rule::settled(
                "in the end no reminder is left",
                "◇□ ¬shows",
                |_, s: &State| s.reminder.until().is_none(),
            ),
            Rule::possible(
                "somebody is reminded after talking to nobody",
                "∃◇ (alone ∧ reminded)",
                |_, s: &State| s.spoke_alone && s.reminded,
            ),
            Rule::possible(
                "somebody is reminded twice",
                "∃◇ reminders = 2",
                |_, s: &State| s.reminders == 2,
            ),
        ]
    }
}

#[test]
fn when_the_reminder_shows() {
    check(&Call {
        now: Instant::now(),
    });
}
