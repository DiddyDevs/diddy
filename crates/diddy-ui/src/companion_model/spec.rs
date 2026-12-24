//! Which microphone is open while a phone comes and goes, in every order in
//! which presses, the call's reports and the phone's reports can come. The
//! call and the phone report on two paths, so one can overtake the other.
//!
//! [`Desk`] is the microphone with the deafen. [`Link`] is one part, camera or
//! microphone, with the core between phone and UI, where an old report of the
//! phone can undo a press for a moment.

use std::collections::{HashSet, VecDeque};

use diddy_core::companion::{Companion, LOST_AFTER, Request as Ask, parse_state};
use diddy_core::{CallAudio, CallEvent, CallParticipant, CallStatus, SystemSoundState};
use diddy_spec::{Model, Rule, check};
use serde_json::json;
use web_time::{Duration, Instant};

use super::*;
use crate::call_state::CallUiState;

struct Desk {
    /// How often a button is pressed or the phone comes or goes.
    clicks: u8,
}

/// What the buttons ask of the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Muted(bool),
    Deafened(bool),
}

#[derive(Clone, Debug)]
struct State {
    ui: CallUiState,
    follow: Follow,
    clicks: u8,
    /// The call as it is, not as the UI knows it.
    audio: CallAudio,
    requests: VecDeque<Request>,
    call_reports: VecDeque<CallAudio>,
    /// Whether the phone's microphone is on, while one is connected.
    phone: Option<bool>,
    phone_reports: VecDeque<Option<bool>>,
    /// What the microphone button was last set to.
    intent: bool,
    /// Our microphone was open when the phone came, and nobody touched the
    /// sound since.
    owed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    PressMicrophone,
    PressSound,
    PhoneComes,
    PhoneGoes,
    /// The call carries out the next request.
    Request,
    CallReport,
    PhoneReport,
    /// Something else in the app changed, which runs `companion::sync` too.
    Redraw,
}

fn session(audio: CallAudio) -> CallSessionView {
    CallSessionView {
        room_id: "!r".into(),
        status: CallStatus::Connected,
        muted: audio.muted,
        deafened: audio.deafened,
        camera_on: false,
        screen_sharing: false,
        system_sound: SystemSoundState::Off,
        watching: HashSet::new(),
        encrypted: false,
        participants: Vec::<CallParticipant>::new(),
        video: Vec::new(),
        notice: None,
        mic_problem: None,
        missing_keys: 0,
        direct: false,
        unverified_device: false,
        ping_ms: None,
    }
}

fn view(microphone: bool) -> CompanionView {
    let only = |microphone| CompanionMedia {
        microphone,
        ..CompanionMedia::default()
    };
    CompanionView {
        room_id: "!r".into(),
        phase: CompanionPhase::Connected,
        wanted: only(true),
        device_id: Some("PHONE".into()),
        sends: only(microphone),
        background: false,
    }
}

impl State {
    fn quiet(&self) -> bool {
        self.requests.is_empty() && self.call_reports.is_empty() && self.phone_reports.is_empty()
    }

    /// `Core::switch_companion`: reports only what changed.
    fn switch_phone(&mut self, on: bool) {
        if self.phone.is_some_and(|now| now != on) {
            self.phone = Some(on);
            self.phone_reports.push_back(self.phone);
        }
    }

    /// `views::call::press_microphone`.
    fn press_microphone(&mut self) {
        if let Some((on, now)) = self.ui.phone_microphone().zip(self.ui.shown_audio()) {
            let (on, undeafen) = press_phone_microphone(on, now.deafened);
            if undeafen {
                self.requests.push_back(Request::Deafened(false));
            }
            self.follow.pressed(Some(on), None);
            self.switch_phone(on);
            self.intent = on;
            return;
        }
        let now = self.ui.live_audio().unwrap();
        let next = self.ui.press_microphone(now);
        self.ask(now, next);
        self.intent = !next.muted;
        self.owed = false;
    }

    fn ask(&mut self, now: CallAudio, next: CallAudio) {
        if next.muted != now.muted {
            self.requests.push_back(Request::Muted(next.muted));
        }
        if next.deafened != now.deafened {
            self.requests.push_back(Request::Deafened(next.deafened));
        }
    }

    /// `companion::sync`.
    fn sync(&mut self) {
        let actions = self
            .follow
            .step(self.ui.companion.as_ref(), self.ui.session.as_ref(), false);
        for action in actions {
            match action {
                super::Action::OwnMicrophone(on) => self.requests.push_back(Request::Muted(!on)),
                super::Action::PhoneMicrophone(on) => self.switch_phone(on),
                super::Action::OwnCamera(_) | super::Action::Silence(_) => unreachable!(),
            }
        }
    }
}

impl Model for Desk {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let audio = CallAudio {
            muted: false,
            deafened: false,
        };
        let mut ui = CallUiState::default();
        ui.apply(CallEvent::Session(Some(session(audio))));
        State {
            ui,
            follow: Follow::default(),
            clicks: 0,
            audio,
            requests: VecDeque::new(),
            call_reports: VecDeque::new(),
            phone: None,
            phone_reports: VecDeque::new(),
            intent: true,
            owed: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Redraw];
        if s.clicks < self.clicks {
            // Nobody presses again before the app has caught up.
            if s.quiet() {
                actions.extend([Action::PressMicrophone, Action::PressSound]);
                if s.phone.is_none() {
                    actions.push(Action::PhoneComes);
                }
            }
            if s.phone.is_some() {
                actions.push(Action::PhoneGoes);
            }
        }
        for (waiting, action) in [
            (!s.requests.is_empty(), Action::Request),
            (!s.call_reports.is_empty(), Action::CallReport),
            (!s.phone_reports.is_empty(), Action::PhoneReport),
        ] {
            if waiting {
                actions.push(action);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Request | Action::CallReport | Action::PhoneReport
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        s.clicks += u8::from(!self.must_happen(action) && *action != Action::Redraw);
        match action {
            Action::PressMicrophone => s.press_microphone(),
            Action::PressSound => {
                let now = s.ui.live_audio().unwrap();
                let next = s.ui.press_sound(now);
                s.ask(now, next);
                s.owed = false;
            }
            Action::PhoneComes => {
                s.owed = !s.audio.muted;
                // It was asked for its microphone, so that is on.
                s.intent = true;
                s.phone = Some(true);
                s.phone_reports.push_back(s.phone);
            }
            Action::PhoneGoes => {
                s.phone = None;
                s.phone_reports.push_back(None);
            }
            Action::Request => {
                match s.requests.pop_front().unwrap() {
                    Request::Muted(muted) => s.audio.muted = muted,
                    Request::Deafened(deafened) => s.audio.deafened = deafened,
                }
                s.call_reports.push_back(s.audio);
            }
            Action::CallReport => {
                let audio = s.call_reports.pop_front().unwrap();
                s.ui.apply(CallEvent::Session(Some(session(audio))));
                s.sync();
            }
            Action::PhoneReport => {
                s.ui.companion = s.phone_reports.pop_front().unwrap().map(view);
                s.sync();
            }
            Action::Redraw => s.sync(),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "never two open microphones",
                "◇□ ¬(own ∧ phone)",
                |_, s: &State| s.audio.muted || s.phone != Some(true),
            ),
            Rule::settled(
                "deafened, no microphone is open",
                "◇□ (deaf ⇒ ¬own ∧ ¬phone)",
                |_, s: &State| !s.audio.deafened || s.audio.muted && s.phone != Some(true),
            ),
            Rule::settled(
                "the phone does what the button was last set to",
                "◇□ (connected ∧ ¬deaf ⇒ phone = button)",
                |_, s: &State| s.audio.deafened || s.phone.is_none_or(|on| on == s.intent),
            ),
            Rule::settled(
                "switched off, no microphone opens by itself",
                "◇□ (own ⇒ button)",
                |_, s: &State| s.audio.muted || s.intent,
            ),
            Rule::settled(
                "our microphone comes back when the phone is gone",
                "◇□ (¬connected ∧ owed ∧ button ⇒ own)",
                |_, s: &State| s.phone.is_some() || !s.owed || !s.intent || !s.audio.muted,
            ),
            Rule::possible(
                "the phone takes over",
                "∃◇ (phone ∧ ¬own)",
                |_, s: &State| s.phone == Some(true) && s.audio.muted,
            ),
        ]
    }
}

#[test]
fn a_phone_comes_and_goes() {
    check(&Desk { clicks: 8 });
}

/// One part of the call, the phone and the core in between.
struct Link {
    part: Part,
    /// How often somebody presses something or the phone comes or goes.
    clicks: u8,
    start: Instant,
}

/// A message from the phone.
#[derive(Clone, Copy, Debug)]
enum Report {
    /// Whether the part is on. `switched_off`: somebody did that on the phone,
    /// and nobody pressed here since.
    State {
        on: bool,
        switched_off: bool,
    },
    Left,
}

#[derive(Clone, Debug)]
struct Wire {
    core: Companion,
    /// What the core told the UI last, and what is still on its way there.
    told: Option<CompanionView>,
    views: VecDeque<Option<CompanionView>>,
    ui: CallUiState,
    follow: Follow,
    clicks: u8,
    requests: u8,
    /// Ours is open, as the call has it.
    own: bool,
    to_call: VecDeque<bool>,
    call_reports: VecDeque<bool>,
    /// Whether the phone's is on, while it is there.
    phone: Option<bool>,
    to_phone: VecDeque<bool>,
    from_phone: VecDeque<Report>,
    /// What the button was last set to, here or (once heard of) on the phone.
    button: bool,
    /// Ours was open when the phone came, and nobody switched off since.
    owed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Press,
    /// "Ask My Phone", and the phone joins.
    PhoneComes,
    /// "Disconnect" here.
    Disconnect,
    SwitchOffOnPhone,
    /// The phone says again how it is.
    Heartbeat,
    PhoneLeaves,
    /// Closed or no network: the core gives up on it.
    PhoneLost,
    ToPhone,
    FromPhone,
    /// The UI takes in the next view, or all that wait at once.
    View,
    AllViews,
    Call,
    CallReport,
    Redraw,
}

impl Wire {
    fn heard(&self) -> bool {
        self.core
            .view()
            .is_some_and(|view| view.phase == CompanionPhase::Connected)
    }

    fn shown(&self) -> bool {
        connected(self.ui.companion.as_ref()).is_some()
    }

    /// `Core::update_companion` tells only changes.
    fn tell(&mut self) {
        if self.core.view() != self.told.as_ref() {
            self.told = self.core.view().cloned();
            self.views.push_back(self.told.clone());
        }
    }

    fn take_view(&mut self) {
        self.ui.companion = self.views.pop_front().unwrap();
    }

    fn gone(&mut self) {
        self.phone = None;
        self.to_phone.clear();
    }
}

impl Link {
    fn media(&self, on: bool) -> CompanionMedia {
        let media = CompanionMedia::default();
        if on { self.part.toggled(media) } else { media }
    }

    fn call(&self, own: bool) -> CallSessionView {
        let camera = self.part == Part::Camera;
        CallSessionView {
            camera_on: camera && own,
            ..session(CallAudio {
                muted: !camera && !own,
                deafened: false,
            })
        }
    }

    /// The phone's message, as the core reads it.
    fn hear(&self, s: &mut Wire, joined: bool, on: bool, asks: bool) {
        let media = self.media(on);
        let state = parse_state(&json!({
            "v": 1, "request_id": s.requests.to_string(), "device_id": "PHONE",
            "joined": joined, "awaiting_confirm": asks, "background": false,
            "camera": media.camera, "microphone": media.microphone,
        }));
        let _ = s.core.receive(state.unwrap(), self.start);
        s.tell();
    }

    /// `views::call::set_camera` and `press_microphone`.
    fn press(&self, s: &mut Wire) {
        let phone = match self.part {
            Part::Camera => s.ui.phone_camera(),
            _ => s.ui.phone_microphone(),
        };
        let on = if let Some(on) = phone {
            let on = match self.part {
                Part::Camera => !on,
                _ => press_phone_microphone(on, false).0,
            };
            let media = match self.part {
                Part::Camera => (None, Some(on)),
                _ => (Some(on), None),
            };
            s.follow.pressed(media.0, media.1);
            // Nothing comes of it when the core has given the phone up.
            if !s.core.switch(media.0, media.1).is_empty() && s.phone.is_some() {
                s.to_phone.push_back(on);
            }
            s.tell();
            on
        } else {
            let on = match self.part {
                Part::Camera => !s.ui.session.as_ref().unwrap().camera_on,
                _ => {
                    let now = s.ui.live_audio().unwrap();
                    !s.ui.press_microphone(now).muted
                }
            };
            s.to_call.push_back(on);
            on
        };
        s.button = on;
        s.owed &= on;
        // What the phone did before this press no longer counts.
        for report in &mut s.from_phone {
            if let Report::State { switched_off, .. } = report {
                *switched_off = false;
            }
        }
    }

    /// `companion::sync`.
    fn sync(&self, s: &mut Wire) {
        let actions = s
            .follow
            .step(s.ui.companion.as_ref(), s.ui.session.as_ref(), false);
        for action in actions {
            match (self.part, action) {
                (Part::Camera, super::Action::OwnCamera(on))
                | (Part::Microphone, super::Action::OwnMicrophone(on)) => s.to_call.push_back(on),
                (_, action) => unreachable!("{action:?}"),
            }
        }
    }
}

impl Model for Link {
    type State = Wire;
    type Action = Step;

    fn start(&self) -> Wire {
        let mut ui = CallUiState::default();
        ui.apply(CallEvent::Session(Some(self.call(true))));
        Wire {
            core: Companion::default(),
            told: None,
            views: VecDeque::new(),
            ui,
            follow: Follow::default(),
            clicks: 0,
            requests: 0,
            own: true,
            to_call: VecDeque::new(),
            call_reports: VecDeque::new(),
            phone: None,
            to_phone: VecDeque::new(),
            from_phone: VecDeque::new(),
            button: true,
            owed: false,
        }
    }

    fn actions(&self, s: &Wire) -> Vec<Step> {
        let mut actions = vec![Step::Redraw];
        let caught_up = s.to_call.is_empty() && s.call_reports.is_empty();
        let quiet =
            caught_up && s.views.is_empty() && s.to_phone.is_empty() && s.from_phone.is_empty();
        // A phone that just joined is on screen before anybody does anything.
        let seen = s.shown() || !s.heard();
        if s.clicks < self.clicks && seen {
            if caught_up {
                actions.push(Step::Press);
            }
            if quiet && s.phone.is_none() && !s.heard() {
                actions.push(Step::PhoneComes);
            }
            if s.shown() && s.views.is_empty() {
                actions.push(Step::Disconnect);
            }
            if let Some(on) = s.phone {
                actions.push(Step::PhoneLeaves);
                if s.heard() {
                    actions.push(Step::PhoneLost);
                }
                // It has heard everything said here.
                if on && s.to_phone.is_empty() {
                    actions.push(Step::SwitchOffOnPhone);
                }
                if s.from_phone.is_empty() {
                    actions.push(Step::Heartbeat);
                }
            }
        }
        for (waiting, action) in [
            (!s.to_phone.is_empty(), Step::ToPhone),
            (!s.from_phone.is_empty(), Step::FromPhone),
            (!s.views.is_empty(), Step::View),
            (s.views.len() > 1, Step::AllViews),
            (!s.to_call.is_empty(), Step::Call),
            (!s.call_reports.is_empty(), Step::CallReport),
        ] {
            if waiting {
                actions.push(action);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Step) -> bool {
        matches!(
            action,
            Step::ToPhone
                | Step::FromPhone
                | Step::View
                | Step::AllViews
                | Step::Call
                | Step::CallReport
        )
    }

    fn apply(&self, s: &mut Wire, action: &Step) {
        s.clicks += u8::from(!self.must_happen(action) && *action != Step::Redraw);
        match action {
            Step::Press => self.press(s),
            Step::PhoneComes => {
                s.requests += 1;
                let ask = Ask {
                    id: s.requests.to_string(),
                    room_id: "!r".into(),
                    room_name: String::new(),
                    own_device: "PC".into(),
                    wanted: self.media(true),
                    devices: vec!["PHONE".into()],
                };
                let _ = s.core.ask(ask, 0, self.start);
                s.tell();
                self.hear(s, true, false, true);
                s.phone = Some(true);
                s.button = true;
                s.owed = s.own;
            }
            Step::Disconnect => {
                let _ = s.core.end();
                s.tell();
                s.gone();
                s.from_phone.clear();
            }
            Step::SwitchOffOnPhone => {
                s.phone = Some(false);
                s.owed = false;
                s.from_phone.push_back(Report::State {
                    on: false,
                    switched_off: true,
                });
            }
            Step::Heartbeat => s.from_phone.push_back(Report::State {
                on: s.phone.unwrap(),
                switched_off: false,
            }),
            Step::PhoneLeaves => {
                s.gone();
                s.from_phone.push_back(Report::Left);
            }
            Step::PhoneLost => {
                let _ = s
                    .core
                    .tick(self.start + LOST_AFTER + Duration::from_secs(1));
                s.tell();
                s.gone();
                s.from_phone.clear();
            }
            Step::ToPhone => {
                let on = s.to_phone.pop_front().unwrap();
                if s.phone.is_some_and(|now| now != on) {
                    s.phone = Some(on);
                    s.from_phone.push_back(Report::State {
                        on,
                        switched_off: false,
                    });
                }
            }
            Step::FromPhone => match s.from_phone.pop_front().unwrap() {
                Report::State { on, switched_off } => {
                    if switched_off && s.heard() {
                        s.button = false;
                    }
                    self.hear(s, true, on, false);
                }
                Report::Left => self.hear(s, false, false, false),
            },
            Step::View => {
                s.take_view();
                self.sync(s);
            }
            Step::AllViews => {
                while !s.views.is_empty() {
                    s.take_view();
                }
                self.sync(s);
            }
            Step::Call => {
                s.own = s.to_call.pop_front().unwrap();
                s.call_reports.push_back(s.own);
            }
            Step::CallReport => {
                let own = s.call_reports.pop_front().unwrap();
                s.ui.apply(CallEvent::Session(Some(self.call(own))));
                self.sync(s);
            }
            Step::Redraw => self.sync(s),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        let camera = self.part == Part::Camera;
        let name =
            |camera_name, microphone_name| if camera { camera_name } else { microphone_name };
        vec![
            Rule::settled(
                name("never two open cameras", "never two open microphones"),
                "◇□ ¬(own ∧ phone)",
                |_, s: &Wire| !s.own || s.phone != Some(true),
            ),
            Rule::settled(
                name(
                    "switched off, no camera opens by itself",
                    "switched off, no microphone opens by itself",
                ),
                "◇□ (own ⇒ button)",
                |_, s: &Wire| !s.own || s.button,
            ),
            Rule::settled(
                name(
                    "the phone's camera does what the button was last set to",
                    "the phone does what the button was last set to",
                ),
                "◇□ (connected ⇒ phone = button)",
                |_, s: &Wire| !s.heard() || s.phone.is_none_or(|on| on == s.button),
            ),
            Rule::settled(
                name(
                    "our camera comes back when the phone is gone",
                    "our microphone comes back when the phone is gone",
                ),
                "◇□ (¬connected ∧ owed ⇒ own)",
                |_, s: &Wire| s.phone.is_some() || !s.owed || s.own,
            ),
            Rule::possible(
                "the phone takes over",
                "∃◇ (phone ∧ ¬own)",
                |_, s: &Wire| s.phone == Some(true) && !s.own,
            ),
            Rule::possible(
                "an old report says on after off was pressed",
                "∃◇ (shown ∧ ¬button)",
                |link, s: &Wire| {
                    let shown = match link.part {
                        Part::Camera => s.ui.phone_camera(),
                        _ => s.ui.phone_microphone(),
                    };
                    shown == Some(true) && !s.button
                },
            ),
        ]
    }
}

fn link(part: Part) {
    check(&Link {
        part,
        clicks: 6,
        start: Instant::now(),
    });
}

#[test]
fn a_camera_and_a_phone_that_reports_late() {
    link(Part::Camera);
}

#[test]
fn a_microphone_and_a_phone_that_reports_late() {
    link(Part::Microphone);
}
