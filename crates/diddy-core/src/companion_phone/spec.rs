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

/// The computer's camera button, the app going to the background and back, and the user's
/// answer to the system's question, around a phone that is at work.
struct Camera {
    start: Instant,
    clicks: u8,
}

#[derive(Clone, Debug)]
struct Lens {
    phone: PhoneRole,
    tasks: VecDeque<Task>,
    /// "Camera on"s that wait for the permission.
    asking: u8,
    /// What the user said to the system's question.
    answer: Option<bool>,
    /// "Camera on"s the call has, whose first picture is not there yet.
    starting: u8,
    sending: bool,
    /// The computer's last word.
    asked: bool,
    background: bool,
    clicks: u8,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Computer(bool),
    Background(bool),
    Work,
    Answer(bool),
    /// The permission is there: the phone looks whether the camera is still wanted.
    Allowed,
    Picture,
    /// The system cut the start off, as it may while the app is away.
    Interrupted,
    Clock,
}

const CAMERA: CompanionMedia = CompanionMedia {
    camera: true,
    microphone: false,
    screen: false,
};

impl Camera {
    fn later(&self) -> Instant {
        self.start + FOLLOWS_WITHIN
    }
}

impl Lens {
    fn todo(&mut self, tasks: Vec<Task>) {
        self.tasks.extend(
            tasks
                .into_iter()
                .filter(|t| matches!(t, Task::Switch { .. })),
        );
    }

    fn done(&mut self, failed: bool, now: Instant) {
        let tasks = self.phone.camera_done("1", failed, now);
        self.todo(tasks);
    }

    /// The call says what it sends.
    fn observe(&mut self, now: Instant) {
        let sends = CompanionMedia {
            camera: self.sending,
            ..CompanionMedia::default()
        };
        let tasks = self.phone.observe(sends, true, now);
        self.todo(tasks);
    }
}

impl Model for Camera {
    type State = Lens;
    type Action = Step;

    /// Joined and confirmed, the camera not asked for yet.
    fn start(&self) -> Lens {
        let now = self.start;
        let mut computer = Companion::default();
        let request = Request {
            id: "1".into(),
            room_id: "!r".into(),
            room_name: String::new(),
            own_device: "PC".into(),
            wanted: CAMERA,
            devices: vec!["PHONE".into()],
        };
        let asks = computer.ask(request, 1, now);
        let mut phone = PhoneRole::new("PHONE".into());
        phone.ask(parse_request(&asks[0].content).expect("a request"), 1, now);
        let _ = phone.accept(CompanionMedia::default(), now);
        let _ = phone.joined("1", now);
        let confirmed = json!({ "v": 1, "request_id": "1", "confirmed": true });
        let _ = phone.control(parse_control(&confirmed).expect("a control"), now);
        let _ = phone.observe(CompanionMedia::default(), true, now);
        Lens {
            phone,
            tasks: VecDeque::new(),
            asking: 0,
            answer: None,
            starting: 0,
            sending: false,
            asked: false,
            background: false,
            clicks: 0,
        }
    }

    fn actions(&self, s: &Lens) -> Vec<Step> {
        let mut actions = Vec::new();
        if s.clicks < self.clicks {
            actions.push(Step::Computer(!s.asked));
            actions.push(Step::Background(!s.background));
        }
        if !s.tasks.is_empty() {
            actions.push(Step::Work);
        }
        if s.asking > 0 {
            match s.answer {
                None => actions.extend([true, false].map(Step::Answer)),
                Some(_) => actions.push(Step::Allowed),
            }
        }
        if s.starting > 0 {
            actions.push(if s.background {
                Step::Interrupted
            } else {
                Step::Picture
            });
        }
        // The call follows a switch well within the time the phone gives it.
        let mut ticked = s.phone.clone();
        let _ = ticked.tick(self.later());
        if s.tasks.is_empty() && format!("{ticked:?}") != format!("{:?}", s.phone) {
            actions.push(Step::Clock);
        }
        actions
    }

    fn must_happen(&self, action: &Step) -> bool {
        !matches!(
            action,
            Step::Computer(_) | Step::Background(_) | Step::Interrupted
        )
    }

    fn apply(&self, s: &mut Lens, action: &Step) {
        let now = self.start;
        match *action {
            Step::Computer(on) => {
                s.clicks += 1;
                s.asked = on;
                let content = json!({ "v": 1, "request_id": "1", "camera": on });
                let control = parse_control(&content).expect("a control");
                let tasks = s.phone.control(control, now);
                s.todo(tasks);
            }
            Step::Background(away) => {
                s.clicks += 1;
                s.background = away;
                let tasks = s.phone.set_background(away, now);
                s.todo(tasks);
            }
            Step::Work => match s.tasks.pop_front().expect("a task") {
                Task::Switch {
                    camera: Some(true), ..
                } => s.asking += 1,
                Task::Switch {
                    camera: Some(false),
                    ..
                } => {
                    s.sending = false;
                    // The call answers whoever waited for the start it calls off.
                    for _ in 0..std::mem::take(&mut s.starting) {
                        s.done(false, now);
                    }
                    s.observe(now);
                }
                _ => {}
            },
            Step::Answer(granted) => s.answer = Some(granted),
            Step::Allowed => {
                s.asking -= 1;
                if s.answer != Some(true) {
                    s.done(true, now);
                } else if !s.phone.wants_camera("1") || s.sending {
                    s.done(false, now);
                } else {
                    s.starting += 1;
                }
            }
            Step::Picture => {
                s.sending = true;
                for _ in 0..std::mem::take(&mut s.starting) {
                    s.done(false, now);
                }
                s.observe(now);
            }
            Step::Interrupted => {
                for _ in 0..std::mem::take(&mut s.starting) {
                    s.done(true, now);
                }
            }
            Step::Clock => {
                let tasks = s.phone.tick(self.later());
                s.todo(tasks);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "a camera is only started for the computer's last word, with the app there",
                "□ (starting′ > starting ⇒ asked ∧ ¬background)",
                |_, before: &Lens, _, after: &Lens| {
                    after.starting <= before.starting || before.asked && !before.background
                },
            ),
            Rule::settled(
                "a camera called off stays off",
                "◇□ (sending ⇒ asked)",
                |_, s: &Lens| !s.sending || s.asked,
            ),
            Rule::settled(
                "a camera that is asked for and allowed comes on once the app is there",
                "◇□ (asked ∧ allowed ∧ ¬background ⇒ sending)",
                |_, s: &Lens| !s.asked || s.answer == Some(false) || s.background || s.sending,
            ),
            Rule::settled(
                "the computer is told what the camera does once the app is there",
                "◇□ (¬background ⇒ told = sending)",
                |_, s: &Lens| {
                    s.background
                        || s.phone
                            .view()
                            .work
                            .is_some_and(|work| work.sends.camera == s.sending)
                },
            ),
            Rule::possible(
                "the camera gets to send",
                "∃◇ sending",
                |_, s: &Lens| s.sending,
            ),
        ]
    }
}

#[test]
fn a_camera_the_app_leaves_and_returns_to() {
    check(&Camera {
        start: Instant::now(),
        clicks: 5,
    });
}
