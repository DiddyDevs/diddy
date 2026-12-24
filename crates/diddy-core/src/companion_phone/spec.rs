//! A computer and a phone, both with their real rules, in every order in which their messages,
//! the call, the timers and the buttons on both can come.

use std::collections::VecDeque;

use diddy_spec::{Model, Rule, check};

use super::*;
use crate::companion::{CONTROL, Companion, CompanionPhase, REQUEST, Request, parse_state};

const MICROPHONE: CompanionMedia = CompanionMedia {
    camera: false,
    microphone: true,
    screen: false,
};

struct Desk {
    start: Instant,
    clicks: u8,
}

#[derive(Clone, Debug)]
struct State {
    computer: Companion,
    phone: PhoneRole,
    to_phone: VecDeque<Outgoing>,
    to_computer: VecDeque<Outgoing>,
    /// What the phone still has to do, one after the other.
    tasks: VecDeque<Task>,
    /// The request whose call the phone is in.
    call: Option<String>,
    microphone: bool,
    /// The requests the computer has confirmed, as far as the phone heard.
    confirmed: Vec<String>,
    asked: u8,
    clicks: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Ask,
    /// "Disconnect" or leaving the call on the computer.
    End,
    Join,
    NotNow,
    LeaveOnPhone,
    /// The phone gets to its next task; joining a call can fail.
    Work {
        joins: bool,
    },
    ToPhone,
    ToComputer,
    /// Nobody confirmed.
    ConfirmDue,
    /// The question has been open for too long, on the phone or on the computer.
    QuestionOver,
    AnswerDue,
}

impl State {
    fn todo(&mut self, tasks: Vec<Task>) {
        self.tasks.extend(tasks);
    }

    /// The request the computer has a phone for.
    fn connected(&self) -> bool {
        self.computer
            .view()
            .is_some_and(|view| view.phase == CompanionPhase::Connected)
    }
}

impl Model for Desk {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            computer: Companion::default(),
            phone: PhoneRole::new("PHONE".into()),
            to_phone: VecDeque::new(),
            to_computer: VecDeque::new(),
            tasks: VecDeque::new(),
            call: None,
            microphone: false,
            confirmed: Vec::new(),
            asked: 0,
            clicks: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.clicks < self.clicks {
            if s.asked < 2 {
                actions.push(Action::Ask);
            }
            if s.computer.view().is_some() {
                actions.push(Action::End);
            }
            if s.phone.question.is_some() {
                actions.extend([Action::Join, Action::NotNow]);
            }
            if s.phone.work.is_some() {
                actions.push(Action::LeaveOnPhone);
            }
        }
        match s.tasks.front() {
            Some(Task::Join { .. }) => {
                actions.extend([true, false].map(|joins| Action::Work { joins }));
            }
            Some(_) => actions.push(Action::Work { joins: true }),
            None => {}
        }
        if !s.to_phone.is_empty() {
            actions.push(Action::ToPhone);
        }
        if !s.to_computer.is_empty() {
            actions.push(Action::ToComputer);
        }
        if s.phone.question.is_some() {
            actions.push(Action::QuestionOver);
        }
        if s.phone
            .work
            .as_ref()
            .is_some_and(|work| work.joined.is_some() && work.waits())
        {
            actions.push(Action::ConfirmDue);
        }
        if s.computer
            .view()
            .is_some_and(|view| view.phase == CompanionPhase::Waiting)
        {
            actions.push(Action::AnswerDue);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Work { .. }
                | Action::ToPhone
                | Action::ToComputer
                | Action::ConfirmDue
                | Action::QuestionOver
                | Action::AnswerDue
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let now = self.start;
        match *action {
            Action::Ask => {
                s.asked += 1;
                let request = Request {
                    id: s.asked.to_string(),
                    room_id: "!r".into(),
                    room_name: String::new(),
                    own_device: "PC".into(),
                    wanted: MICROPHONE,
                    devices: vec!["PHONE".into()],
                };
                s.to_phone.extend(s.computer.ask(request, 1, now));
            }
            Action::End => s.to_phone.extend(s.computer.end()),
            Action::Join => {
                let tasks = s.phone.accept(MICROPHONE, now);
                s.todo(tasks);
            }
            Action::NotNow => {
                let tasks = s.phone.decline();
                s.todo(tasks);
            }
            Action::LeaveOnPhone => {
                let tasks = s.phone.leave();
                s.todo(tasks);
            }
            Action::Work { joins } => match s.tasks.pop_front().expect("a task") {
                Task::Tell(message) => s.to_computer.push_back(message),
                Task::Join { request_id, .. } => {
                    let tasks = if joins {
                        s.call = Some(request_id.clone());
                        s.phone.joined(&request_id, now)
                    } else {
                        s.phone.call_ended(&request_id)
                    };
                    s.todo(tasks);
                }
                Task::Leave => {
                    s.call = None;
                    s.microphone = false;
                }
                Task::Switch { microphone, .. } => {
                    if s.call.is_some() {
                        s.microphone = microphone.unwrap_or(s.microphone);
                    }
                }
            },
            Action::ToPhone => {
                let message = s.to_phone.pop_front().expect("a message");
                if message.event_type == REQUEST {
                    let request = parse_request(&message.content).expect("a request");
                    s.phone.ask(request, 1, now);
                } else {
                    assert_eq!(message.event_type, CONTROL);
                    let control = parse_control(&message.content).expect("a control");
                    if control.confirmed && !s.confirmed.contains(&control.request_id) {
                        s.confirmed.push(control.request_id.clone());
                    }
                    let tasks = s.phone.control(control, now);
                    s.todo(tasks);
                }
            }
            Action::ToComputer => {
                let message = s.to_computer.pop_front().expect("a message");
                let state = parse_state(&message.content).expect("a state");
                s.to_phone.extend(s.computer.receive(state, now));
            }
            Action::ConfirmDue => {
                let tasks = s.phone.tick(now + CONFIRM_WITHIN);
                s.todo(tasks);
            }
            Action::QuestionOver => {
                s.phone.question = None;
            }
            Action::AnswerDue => s.to_phone.extend(s.computer.tick(now + ANSWER_WITHIN)),
        }
        let clicked = matches!(
            action,
            Action::Ask | Action::End | Action::Join | Action::NotNow | Action::LeaveOnPhone
        );
        s.clicks += u8::from(clicked);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "the microphone is only open for a computer that has confirmed",
                "□ (microphone ⇒ call ∈ confirmed)",
                |_, s: &State| {
                    !s.microphone
                        || s.call
                            .as_ref()
                            .is_some_and(|call| s.confirmed.contains(call))
                },
            ),
            Rule::settled(
                "the phone sends for nobody else than a computer that shows it",
                "◇□ (microphone ⇒ connected)",
                |_, s: &State| !s.microphone || s.connected(),
            ),
            Rule::settled(
                "the phone stays in no call it does not work for",
                "◇□ (call = work)",
                |_, s: &State| {
                    s.call.as_deref() == s.phone.work.as_ref().map(|work| work.request.id.as_str())
                },
            ),
            Rule::settled(
                "a phone the computer shows as connected sends",
                "◇□ (connected ⇒ microphone)",
                |_, s: &State| !s.connected() || s.microphone,
            ),
            Rule::possible(
                "the phone gets to send",
                "∃◇ microphone",
                |_, s: &State| s.microphone,
            ),
        ]
    }
}

#[test]
fn a_computer_and_its_phone() {
    check(&Desk {
        start: Instant::now(),
        clicks: 5,
    });
}
