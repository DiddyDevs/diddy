//! Which microphone is open while a phone comes and goes, in every order in
//! which presses, the call's reports and the phone's reports can come. The
//! call and the phone report on two paths, so one can overtake the other.

use std::collections::{HashSet, VecDeque};

use diddy_core::{CallAudio, CallEvent, CallParticipant, CallStatus, SystemSoundState};
use diddy_spec::{Model, Rule, check};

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
