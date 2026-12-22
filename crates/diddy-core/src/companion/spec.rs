//! One computer and two phones of the same person, in every order in which
//! their messages, the timers and the buttons on all three can come.
//!
//! The computer is the real [`Companion`]. The phones do what the iPhone and
//! Android apps of the previous client do (`Companion.kt`, `CallSession.kt`):
//! they join when their owner says so, start camera and microphone only after
//! `confirmed`, and leave on `end` or when no `confirmed` comes.

use std::collections::VecDeque;

use diddy_spec::{Model, Rule, check};

use super::*;

const PHONES: [&str; 2] = ["A", "B"];

struct Household {
    start: Instant,
    /// How often a person presses something or a network drops.
    clicks: u8,
}

/// A message to a phone, as the phone reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToPhone {
    Request(u8),
    Confirmed(u8),
    End(u8),
}

/// A message from a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToComputer {
    /// Joined, waits for `confirmed`.
    Asks(u8),
    /// Joined, camera and microphone run.
    Runs(u8),
    Left(u8),
}

#[derive(Clone, Debug, Default)]
struct Phone {
    inbox: VecDeque<ToPhone>,
    outbox: VecDeque<ToComputer>,
    /// The question on its screen.
    question: Option<u8>,
    joined: Option<u8>,
    /// Camera and microphone run.
    sends: bool,
    /// The app was closed for good without a word.
    dead: bool,
}

impl Phone {
    fn leave(&mut self) {
        if let Some(request) = self.joined.take() {
            self.sends = false;
            self.outbox.push_back(ToComputer::Left(request));
        }
    }

    fn read(&mut self, message: ToPhone) {
        match message {
            ToPhone::Request(request) => self.question = Some(request),
            ToPhone::Confirmed(request) => {
                if self.joined == Some(request) {
                    self.sends = true;
                    self.outbox.push_back(ToComputer::Runs(request));
                }
            }
            ToPhone::End(request) => {
                if self.question == Some(request) {
                    self.question = None;
                }
                if self.joined == Some(request) {
                    self.leave();
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct State {
    computer: Companion,
    phones: [Phone; 2],
    asked: u8,
    clicks: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// "Ask My Phone": both are asked.
    Ask,
    /// "Cancel", "Disconnect" or leaving the call.
    End,
    Join(usize),
    NotNow(usize),
    LeaveOn(usize),
    Kill(usize),
    /// The phone gives up waiting for `confirmed`.
    GiveUp(usize),
    /// The next message arrives at the phone, or from it.
    ToPhone(usize),
    FromPhone(usize),
    /// Two minutes without an answer.
    AnswerDue,
    /// Nothing heard from the connected phone for too long.
    Silence,
    NoticeOver,
}

impl State {
    fn phase(&self) -> Option<CompanionPhase> {
        self.computer.view().map(|view| view.phase)
    }

    /// The phone the computer is connected to, and for which request.
    fn connected(&self) -> Option<(usize, u8)> {
        let current = self.computer.current.as_ref()?;
        if current.view.phase != CompanionPhase::Connected {
            return None;
        }
        let phone = PHONES
            .iter()
            .position(|id| current.view.device_id.as_deref() == Some(*id))?;
        Some((phone, current.request_id.parse().ok()?))
    }

    fn deliver(&mut self, messages: Vec<Outgoing>) {
        for message in messages {
            let request = message.content["request_id"].as_str().unwrap();
            let request = request.parse().unwrap();
            let read = if message.event_type == REQUEST {
                ToPhone::Request(request)
            } else if message.content["end"] == true {
                ToPhone::End(request)
            } else {
                assert_eq!(message.content["confirmed"], true);
                ToPhone::Confirmed(request)
            };
            for device in message.devices {
                let phone = PHONES.iter().position(|id| *id == device).unwrap();
                self.phones[phone].inbox.push_back(read);
            }
        }
    }

    /// The connected or asking computer after `wait` more without a word.
    fn wait(&mut self, wait: Duration) {
        let since = self.computer.current.as_ref().unwrap().since;
        let out = self.computer.tick(since + wait);
        self.deliver(out);
    }
}

impl Model for Household {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State::default()
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        let may_click = s.clicks < self.clicks;
        if may_click {
            if s.asked < 2 {
                actions.push(Action::Ask);
            }
            if s.phase().is_some() {
                actions.push(Action::End);
            }
        }
        for (index, phone) in s.phones.iter().enumerate() {
            if !phone.outbox.is_empty() {
                actions.push(Action::FromPhone(index));
            }
            if phone.dead {
                continue;
            }
            if !phone.inbox.is_empty() {
                actions.push(Action::ToPhone(index));
            }
            if phone.joined.is_some() && !phone.sends {
                actions.push(Action::GiveUp(index));
            }
            if may_click {
                if phone.question.is_some() {
                    actions.extend([Action::Join(index), Action::NotNow(index)]);
                }
                if phone.joined.is_some() {
                    actions.extend([Action::LeaveOn(index), Action::Kill(index)]);
                }
            }
        }
        match s.phase() {
            Some(CompanionPhase::Waiting) => actions.push(Action::AnswerDue),
            // A living phone can be cut off from the network too.
            Some(CompanionPhase::Connected) => actions.push(Action::Silence),
            Some(CompanionPhase::Left | CompanionPhase::Lost) => actions.push(Action::NoticeOver),
            _ => {}
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::GiveUp(_)
                | Action::ToPhone(_)
                | Action::FromPhone(_)
                | Action::AnswerDue
                | Action::NoticeOver
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Ask => {
                s.asked += 1;
                let request = Request {
                    id: s.asked.to_string(),
                    room_id: "!r".into(),
                    room_name: String::new(),
                    own_device: "PC".into(),
                    wanted: CompanionMedia {
                        microphone: true,
                        ..CompanionMedia::default()
                    },
                    devices: PHONES.map(str::to_owned).to_vec(),
                };
                let out = s.computer.ask(request, 0, self.start);
                s.deliver(out);
            }
            Action::End => {
                let out = s.computer.end();
                s.deliver(out);
            }
            Action::Join(index) => {
                let phone = &mut s.phones[index];
                // Joining leaves the call it was in.
                phone.leave();
                phone.joined = phone.question.take();
                let request = phone.joined.unwrap();
                phone.outbox.push_back(ToComputer::Asks(request));
            }
            Action::NotNow(index) => {
                let phone = &mut s.phones[index];
                let request = phone.question.take().unwrap();
                phone.outbox.push_back(ToComputer::Left(request));
            }
            Action::LeaveOn(index) | Action::GiveUp(index) => s.phones[index].leave(),
            Action::Kill(index) => {
                let phone = &mut s.phones[index];
                *phone = Phone {
                    outbox: std::mem::take(&mut phone.outbox),
                    dead: true,
                    ..Phone::default()
                };
            }
            Action::ToPhone(index) => {
                let message = s.phones[index].inbox.pop_front().unwrap();
                s.phones[index].read(message);
            }
            Action::FromPhone(index) => {
                let message = s.phones[index].outbox.pop_front().unwrap();
                let (request, joined, asks) = match message {
                    ToComputer::Asks(request) => (request, true, true),
                    ToComputer::Runs(request) => (request, true, false),
                    ToComputer::Left(request) => (request, false, false),
                };
                let state = parse_state(&json!({
                    "v": 1, "request_id": request.to_string(), "device_id": PHONES[index],
                    "joined": joined, "awaiting_confirm": asks, "microphone": joined && !asks,
                    "background": false,
                }));
                let out = s.computer.receive(state.unwrap(), self.start);
                s.deliver(out);
            }
            Action::AnswerDue => s.wait(ANSWER_WITHIN),
            Action::Silence => s.wait(LOST_AFTER + Duration::from_secs(1)),
            Action::NoticeOver => s.wait(NOTICE_FOR),
        }
        let clicked = matches!(
            action,
            Action::Ask
                | Action::End
                | Action::Join(_)
                | Action::NotNow(_)
                | Action::LeaveOn(_)
                | Action::Kill(_)
        );
        s.clicks += u8::from(clicked);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "no phone sends camera or microphone for nobody",
                "◇□ (sends(p, r) ⇒ connected = (p, r))",
                |_, s: &State| {
                    s.phones.iter().enumerate().all(|(index, phone)| {
                        !phone.sends
                            || phone.joined.map(|request| (index, request)) == s.connected()
                    })
                },
            ),
            Rule::settled(
                "a living phone the computer shows as connected is there",
                "◇□ (connected = (p, r) ∧ ¬dead(p) ⇒ sends(p, r))",
                |_, s: &State| {
                    s.connected().is_none_or(|(index, request)| {
                        let phone = &s.phones[index];
                        phone.dead || phone.sends && phone.joined == Some(request)
                    })
                },
            ),
            Rule::settled(
                "no question stays open on a phone",
                "◇□ ¬question",
                |_, s: &State| s.phones.iter().all(|p| p.dead || p.question.is_none()),
            ),
            Rule::settled(
                "the computer does not wait for ever",
                "◇□ (phase ≠ waiting)",
                |_, s: &State| s.phase() != Some(CompanionPhase::Waiting),
            ),
            Rule::step(
                "a join nobody waits for is answered with end",
                "□ (a = joined(p, r) ∧ connected′ ≠ (p, r) ⇒ end(r) → p)",
                |_, before: &State, action, after: &State| {
                    let Action::FromPhone(index) = *action else {
                        return true;
                    };
                    let request = match before.phones[index].outbox[0] {
                        ToComputer::Asks(request) | ToComputer::Runs(request) => request,
                        ToComputer::Left(_) => return true,
                    };
                    after.connected() == Some((index, request))
                        || after.phones[index].inbox.back() == Some(&ToPhone::End(request))
                },
            ),
            Rule::step(
                "only the connected phone changes what is shown",
                "□ (a = from(q) ∧ connected = (p, r) ∧ q ≠ p ⇒ view′ = view)",
                |_, before: &State, action, after: &State| {
                    let Action::FromPhone(index) = *action else {
                        return true;
                    };
                    before.connected().is_none_or(|(phone, _)| {
                        phone == index || before.computer.view() == after.computer.view()
                    })
                },
            ),
            Rule::step(
                "a phone that went silent is lost",
                "□ (a = silence ⇒ phase′ = lost)",
                |_, _: &State, action, after: &State| {
                    *action != Action::Silence || after.phase() == Some(CompanionPhase::Lost)
                },
            ),
            Rule::possible("a phone gets to send", "∃◇ sends", |_, s: &State| {
                s.phones.iter().any(|phone| phone.sends)
            }),
            Rule::possible(
                "both phones can join the same request",
                "∃◇ joined(A) = joined(B)",
                |_, s: &State| {
                    s.phones[0].joined.is_some() && s.phones[0].joined == s.phones[1].joined
                },
            ),
        ]
    }
}

#[test]
fn a_computer_and_two_phones() {
    check(&Household {
        start: Instant::now(),
        clicks: 4,
    });
}
