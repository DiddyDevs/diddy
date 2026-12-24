//! The rules of "Phone as camera & mic" (#90) in the UI: what the call bar's
//! buttons work, what this computer switches off while the phone sends, and
//! the wording of the dialog and of the line above the bar.

use diddy_core::CallSessionView;
use diddy_core::companion::{CompanionMedia, CompanionPhase, CompanionView};

fn connected(view: Option<&CompanionView>) -> Option<&CompanionView> {
    view.filter(|view| view.phase == CompanionPhase::Connected)
}

/// Whether the phone's microphone is on, while the microphone button works
/// the phone instead of this computer.
pub fn phone_microphone(view: Option<&CompanionView>) -> Option<bool> {
    connected(view)
        .filter(|view| view.wanted.microphone)
        .map(|view| view.sends.microphone)
}

/// The same for the camera button.
pub fn phone_camera(view: Option<&CompanionView>) -> Option<bool> {
    connected(view)
        .filter(|view| view.wanted.camera)
        .map(|view| view.sends.camera)
}

/// What the microphone button does while it works the phone: whether its
/// microphone is on then, and whether our sound comes back. Turning it on
/// while deafened lifts the deafen, as for our own microphone.
pub fn press_phone_microphone(on: bool, deafened: bool) -> (bool, bool) {
    if deafened { (true, true) } else { (!on, false) }
}

/// What to do so that the call follows the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    OwnMicrophone(bool),
    OwnCamera(bool),
    PhoneMicrophone(bool),
    /// Stop playing this member: it is our own phone, and hearing its
    /// microphone here would echo.
    Silence(String),
}

/// Keeps the call in step with the phone. Two microphones of one person
/// would echo, so this computer's own microphone and camera are off while the
/// phone sends. Once it is gone, what was on there last comes back here.
#[derive(Clone, Debug, Default)]
pub struct Follow {
    /// We switched our microphone off and owe it back.
    microphone: bool,
    camera: bool,
    /// The phone's camera was on last. Only then ours opens again.
    camera_open: bool,
    /// A button here switched the phone's microphone or camera off. A report
    /// the phone sent before it heard of that can still say "on".
    microphone_off_here: bool,
    camera_off_here: bool,
    /// The deafen here switched the phone's microphone off.
    deafened: bool,
    /// The microphone button was on: the phone's microphone is, or would be
    /// without the deafen. Only then ours opens again.
    open: bool,
    /// We gave our microphone back. If the call was deafened at the same
    /// moment, it has to close again.
    returned: bool,
    silenced: Option<String>,
}

impl Follow {
    /// A button here switched the phone's microphone or camera. The deafen's
    /// own switching is not a press.
    pub fn pressed(&mut self, microphone: Option<bool>, camera: Option<bool>) {
        if let Some(on) = microphone {
            self.microphone_off_here = !on;
        }
        if let Some(on) = camera {
            self.camera_off_here = !on;
        }
    }

    /// `key_decides`: with push to talk the key opens the microphone, not
    /// what it was before.
    pub fn step(
        &mut self,
        view: Option<&CompanionView>,
        session: Option<&CallSessionView>,
        key_decides: bool,
    ) -> Vec<Action> {
        let Some(session) = session else {
            *self = Self::default();
            return Vec::new();
        };
        let mut actions = Vec::new();
        let Some(view) = connected(view).filter(|view| view.room_id == session.room_id) else {
            // What says that the phone is gone also has what it sent last,
            // which can be news: both can arrive at once.
            if let Some(last) = view
                .filter(|view| matches!(view.phase, CompanionPhase::Left | CompanionPhase::Lost))
            {
                self.open = last.sends.microphone || self.deafened;
                self.camera_open = last.sends.camera;
            }
            let mut owed = std::mem::take(self);
            // The press here has the last word over what the phone sent.
            owed.open &= !owed.microphone_off_here;
            owed.camera_open &= !owed.camera_off_here;
            self.returned = owed.returned;
            if owed.microphone && owed.open && !session.deafened && !key_decides {
                self.returned = true;
                actions.push(Action::OwnMicrophone(true));
            } else if session.deafened && !session.muted && std::mem::take(&mut self.returned) {
                actions.push(Action::OwnMicrophone(false));
            }
            if owed.camera && owed.camera_open {
                actions.push(Action::OwnCamera(true));
            }
            return actions;
        };
        self.returned = false;
        if view.wanted.microphone && !session.muted && !self.microphone {
            self.microphone = true;
            actions.push(Action::OwnMicrophone(false));
        }
        if view.wanted.camera && session.camera_on && !self.camera {
            self.camera = true;
            actions.push(Action::OwnCamera(false));
        }
        if session.deafened {
            if view.sends.microphone {
                self.deafened = true;
                actions.push(Action::PhoneMicrophone(false));
            }
        } else if std::mem::take(&mut self.deafened) && !key_decides {
            // Even if it looks on: our own "off" may still be on its way back.
            actions.push(Action::PhoneMicrophone(true));
        }
        self.open = view.sends.microphone || self.deafened;
        self.camera_open = view.sends.camera;
        if let Some(phone) = member_of_phone(view, session)
            && self.silenced.as_deref() != Some(phone)
        {
            self.silenced = Some(phone.to_owned());
            actions.push(Action::Silence(phone.to_owned()));
        }
        actions
    }
}

/// The phone among the people in the call: our own user on its device.
fn member_of_phone<'a>(view: &CompanionView, session: &'a CallSessionView) -> Option<&'a str> {
    let own_user = &session.participants.iter().find(|p| p.is_local)?.user_id;
    session
        .participants
        .iter()
        .find(|p| {
            !p.is_local
                && p.user_id == *own_user
                && p.device_id.is_some()
                && p.device_id == view.device_id
        })
        .map(|p| p.member_id.as_str())
}

/// What the button of the line above the bar does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineButton {
    Cancel,
    Disconnect,
    Dismiss,
}

impl LineButton {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cancel => diddy_i18n::t!("Cancel"),
            Self::Disconnect => diddy_i18n::t!("Disconnect"),
            Self::Dismiss => diddy_i18n::t!("OK"),
        }
    }
}

/// The line above the call bar: its text, whether it is a warning, and its
/// button.
pub fn bar_line(view: &CompanionView) -> (String, bool, LineButton) {
    match view.phase {
        CompanionPhase::Waiting => (
            diddy_i18n::t!("Waiting for your phone…").to_owned(),
            false,
            LineButton::Cancel,
        ),
        CompanionPhase::Connected if view.background && view.sends.camera => (
            diddy_i18n::t!("Phone camera paused: open Diddy on your phone").to_owned(),
            true,
            LineButton::Disconnect,
        ),
        CompanionPhase::Connected => (
            diddy_i18n::t!("Phone: {{parts}}", parts = parts(view.sends)),
            false,
            LineButton::Disconnect,
        ),
        CompanionPhase::Declined | CompanionPhase::TimedOut => {
            let text = outcome(view.phase).unwrap_or_default();
            (text.to_owned(), false, LineButton::Dismiss)
        }
        CompanionPhase::Left | CompanionPhase::Lost => {
            let text = outcome(view.phase).unwrap_or_default();
            let lost = view.phase == CompanionPhase::Lost;
            (text.to_owned(), lost, LineButton::Dismiss)
        }
    }
}

fn parts(sends: CompanionMedia) -> String {
    let parts: Vec<&str> = [
        (sends.camera, diddy_i18n::t!("camera")),
        (sends.microphone, diddy_i18n::t!("microphone")),
        (sends.screen, diddy_i18n::t!("screen")),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    if parts.is_empty() {
        diddy_i18n::t!("connected").to_owned()
    } else {
        parts.join(", ")
    }
}

/// How the last request or connection ended, if it did.
pub fn outcome(phase: CompanionPhase) -> Option<&'static str> {
    match phase {
        CompanionPhase::Waiting | CompanionPhase::Connected => None,
        CompanionPhase::Declined => Some(diddy_i18n::t!("Your phone said Not Now.")),
        CompanionPhase::TimedOut => Some(diddy_i18n::t!(
            "Your phone did not answer. Open Diddy there and try again."
        )),
        CompanionPhase::Left => Some(diddy_i18n::t!(
            "Your phone left the call. Using this computer’s mic and camera again."
        )),
        CompanionPhase::Lost => Some(diddy_i18n::t!(
            "Lost your phone (closed or no network). Using this computer’s mic and camera again."
        )),
    }
}

/// The tooltip of the phone button.
pub fn button_label(view: Option<&CompanionView>) -> &'static str {
    match view.map(|view| view.phase) {
        Some(CompanionPhase::Waiting) => diddy_i18n::t!("Waiting for Your Phone…"),
        Some(CompanionPhase::Connected) => diddy_i18n::t!("Phone Connected"),
        _ => diddy_i18n::t!("Use Phone as Camera & Mic"),
    }
}

/// "Seen 5 min ago" for a device in the dialog.
pub fn seen_label(last_seen_ts: Option<u64>, now_ms: u64) -> String {
    let Some(seen) = last_seen_ts else {
        return diddy_i18n::t!("Not seen yet").to_owned();
    };
    let minutes = (now_ms.saturating_sub(seen) + 30_000) / 60_000;
    let hours = (minutes + 30) / 60;
    if minutes < 2 {
        diddy_i18n::t!("Active now").to_owned()
    } else if minutes < 60 {
        diddy_i18n::t!("Seen {{minutes}} min ago", minutes = minutes)
    } else if hours < 48 {
        diddy_i18n::t!("Seen {{hours}} h ago", hours = hours)
    } else {
        diddy_i18n::t!("Seen {{days}} days ago", days = (hours + 12) / 24)
    }
}

/// One thing the phone can send, in the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Camera,
    Microphone,
    Screen,
}

impl Part {
    pub const ALL: [Self; 3] = [Self::Camera, Self::Microphone, Self::Screen];

    pub fn label(self) -> &'static str {
        match self {
            Self::Camera => diddy_i18n::t!("Camera"),
            Self::Microphone => diddy_i18n::t!("Microphone"),
            Self::Screen => diddy_i18n::t!("Screen"),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Camera => diddy_i18n::t!("You can turn it around on the phone."),
            Self::Microphone => {
                diddy_i18n::t!("Usually much better than a computer's microphone.")
            }
            Self::Screen => {
                diddy_i18n::t!("The phone shares its whole screen, apps and games included.")
            }
        }
    }

    pub fn of(self, media: CompanionMedia) -> bool {
        match self {
            Self::Camera => media.camera,
            Self::Microphone => media.microphone,
            Self::Screen => media.screen,
        }
    }

    pub fn toggled(self, mut media: CompanionMedia) -> CompanionMedia {
        let on = match self {
            Self::Camera => &mut media.camera,
            Self::Microphone => &mut media.microphone,
            Self::Screen => &mut media.screen,
        };
        *on = !*on;
        media
    }
}

/// What the dialog suggests: camera and microphone.
pub const SUGGESTED: CompanionMedia = CompanionMedia {
    camera: true,
    microphone: true,
    screen: false,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use diddy_core::{CallParticipant, CallStatus, SystemSoundState};

    use super::*;

    fn view(phase: CompanionPhase) -> CompanionView {
        CompanionView {
            room_id: "!r".into(),
            phase,
            wanted: SUGGESTED,
            device_id: Some("PHONE".into()),
            sends: SUGGESTED,
            background: false,
        }
    }

    fn person(member: &str, user: &str, device: &str, is_local: bool) -> CallParticipant {
        CallParticipant {
            member_id: member.into(),
            user_id: user.into(),
            device_id: Some(device.into()),
            is_local,
            connected: true,
            speaking: false,
            mic_muted: false,
            camera_on: false,
            screen_sharing: false,
            hand_raised: false,
            reaction: None,
            key_problem: None,
        }
    }

    fn session(muted: bool, camera_on: bool, deafened: bool) -> CallSessionView {
        CallSessionView {
            room_id: "!r".into(),
            status: CallStatus::Connected,
            muted,
            deafened,
            camera_on,
            screen_sharing: false,
            system_sound: SystemSoundState::Off,
            watching: HashSet::new(),
            encrypted: true,
            participants: vec![person("m1", "@me:x", "PC", true)],
            video: Vec::new(),
            notice: None,
            mic_problem: None,
            missing_keys: 0,
            direct: false,
            unverified_device: false,
            ping_ms: None,
        }
    }

    #[test]
    fn our_own_microphone_and_camera_pause_for_the_phone_and_come_back() {
        let mut follow = Follow::default();
        let phone = view(CompanionPhase::Connected);
        let live = session(false, true, false);
        assert_eq!(
            follow.step(Some(&view(CompanionPhase::Waiting)), Some(&live), false),
            []
        );
        assert_eq!(
            follow.step(Some(&phone), Some(&live), false),
            [Action::OwnMicrophone(false), Action::OwnCamera(false)]
        );
        // Asked once, even while the call still reports the old state.
        assert_eq!(follow.step(Some(&phone), Some(&live), false), []);
        let paused = session(true, false, false);
        let gone = view(CompanionPhase::Lost);
        assert_eq!(
            follow.step(Some(&gone), Some(&paused), false),
            [Action::OwnMicrophone(true), Action::OwnCamera(true)]
        );
        assert_eq!(follow.step(None, Some(&paused), false), []);
    }

    #[test]
    fn a_camera_switched_off_stays_off_when_the_phone_is_gone() {
        let on = view(CompanionPhase::Connected);
        let mut off = on.clone();
        off.sends.camera = false;
        let mut lost = view(CompanionPhase::Lost);
        let handed_over = session(true, false, false);
        // Whether our camera comes back after the phone takes it over, `steps`
        // happen and `gone` is what says that it is not there any more.
        let back = |steps: &dyn Fn(&mut Follow), gone: Option<&CompanionView>| {
            let mut follow = Follow::default();
            let _ = follow.step(Some(&on), Some(&session(false, true, false)), false);
            steps(&mut follow);
            follow
                .step(gone, Some(&handed_over), false)
                .contains(&Action::OwnCamera(true))
        };
        let step = |follow: &mut Follow, view| {
            let _ = follow.step(Some(view), Some(&handed_over), false);
        };
        assert!(back(&|_| {}, Some(&lost)));
        assert!(back(&|_| {}, None));
        // Switched off here, and the report arrives or not.
        assert!(!back(
            &|f| {
                f.pressed(None, Some(false));
                step(f, &off);
            },
            None
        ));
        assert!(!back(&|f| f.pressed(None, Some(false)), Some(&lost)));
        // A report from before the press still says "on".
        assert!(!back(
            &|f| {
                f.pressed(None, Some(false));
                step(f, &off);
                step(f, &on);
            },
            Some(&lost)
        ));
        // Switched off on the phone, also when that comes with the loss.
        assert!(!back(&|f| step(f, &off), None));
        lost.sends.camera = false;
        assert!(!back(&|_| {}, Some(&lost)));
        // Switched on again. A phone that has not started its camera yet says
        // "off" first; that counts no longer once it says "on".
        lost.sends.camera = true;
        assert!(back(
            &|f| {
                step(f, &off);
                f.pressed(None, Some(false));
                f.pressed(None, Some(true));
                step(f, &on);
            },
            Some(&lost)
        ));
    }

    #[test]
    fn an_old_report_does_not_reopen_a_microphone_switched_off() {
        let mut follow = Follow::default();
        let phone = view(CompanionPhase::Connected);
        let handed_over = session(true, false, false);
        let _ = follow.step(Some(&phone), Some(&session(false, false, false)), false);
        // Sent before the phone heard of the press, so it still says "on".
        follow.pressed(Some(false), None);
        let _ = follow.step(Some(&phone), Some(&handed_over), false);
        assert_eq!(follow.step(None, Some(&handed_over), false), []);
    }

    #[test]
    fn what_was_off_or_is_not_the_phones_stays_as_it_is() {
        let mut follow = Follow::default();
        let phone = view(CompanionPhase::Connected);
        let quiet = session(true, false, false);
        assert_eq!(follow.step(Some(&phone), Some(&quiet), false), []);
        assert_eq!(follow.step(None, Some(&quiet), false), []);
        // Only the screen: our own microphone and camera go on.
        let mut screen = view(CompanionPhase::Connected);
        screen.wanted = CompanionMedia {
            screen: true,
            ..CompanionMedia::default()
        };
        let live = session(false, true, false);
        assert_eq!(follow.step(Some(&screen), Some(&live), false), []);
        assert_eq!(phone_microphone(Some(&screen)), None);
        assert_eq!(phone_camera(Some(&screen)), None);
        // With push to talk or while deafened the microphone stays closed.
        for (deafened, key_decides) in [(false, true), (true, false)] {
            let mut follow = Follow::default();
            let _ = follow.step(Some(&phone), Some(&session(false, false, false)), false);
            assert_eq!(
                follow.step(None, Some(&session(true, false, deafened)), key_decides),
                []
            );
        }
    }

    #[test]
    fn a_new_call_owes_nothing() {
        let mut follow = Follow::default();
        let phone = view(CompanionPhase::Connected);
        let _ = follow.step(Some(&phone), Some(&session(false, true, false)), false);
        assert_eq!(follow.step(None, None, false), []);
        assert_eq!(
            follow.step(None, Some(&session(true, false, false)), false),
            []
        );
    }

    #[test]
    fn deafening_here_silences_the_phones_microphone_too() {
        let mut follow = Follow::default();
        let mut phone = view(CompanionPhase::Connected);
        let deaf = session(true, false, true);
        assert_eq!(
            follow.step(Some(&phone), Some(&deaf), false),
            [Action::PhoneMicrophone(false)]
        );
        phone.sends.microphone = false;
        assert_eq!(follow.step(Some(&phone), Some(&deaf), false), []);
        let hearing = session(true, false, false);
        assert_eq!(
            follow.step(Some(&phone), Some(&hearing), false),
            [Action::PhoneMicrophone(true)]
        );
        // Switched off by its button: undeafening leaves it off.
        assert_eq!(follow.step(Some(&phone), Some(&deaf), false), []);
        assert_eq!(follow.step(Some(&phone), Some(&hearing), false), []);
    }

    #[test]
    fn the_phone_is_not_played_here() {
        let mut follow = Follow::default();
        let phone = view(CompanionPhase::Connected);
        let mut session = session(true, false, false);
        session
            .participants
            .push(person("m2", "@other:x", "PHONE", false));
        session
            .participants
            .push(person("m3", "@me:x", "TABLET", false));
        assert_eq!(follow.step(Some(&phone), Some(&session), false), []);
        session
            .participants
            .push(person("m4", "@me:x", "PHONE", false));
        assert_eq!(
            follow.step(Some(&phone), Some(&session), false),
            [Action::Silence("m4".into())]
        );
        assert_eq!(follow.step(Some(&phone), Some(&session), false), []);
    }

    #[test]
    fn the_buttons_work_the_phone_while_it_is_connected() {
        let mut phone = view(CompanionPhase::Connected);
        assert_eq!(phone_microphone(Some(&phone)), Some(true));
        phone.sends.camera = false;
        assert_eq!(phone_camera(Some(&phone)), Some(false));
        assert_eq!(phone_microphone(Some(&view(CompanionPhase::Waiting))), None);
        assert_eq!(phone_microphone(None), None);
        assert_eq!(press_phone_microphone(true, false), (false, false));
        assert_eq!(press_phone_microphone(false, false), (true, false));
        assert_eq!(press_phone_microphone(false, true), (true, true));
    }

    #[test]
    fn the_line_says_what_the_phone_does() {
        let mut phone = view(CompanionPhase::Connected);
        assert_eq!(
            bar_line(&phone),
            (
                "Phone: camera, microphone".into(),
                false,
                LineButton::Disconnect
            )
        );
        phone.background = true;
        assert!(bar_line(&phone).1);
        phone.sends = CompanionMedia::default();
        assert_eq!(bar_line(&phone).0, "Phone: connected");
        assert_eq!(
            bar_line(&view(CompanionPhase::Waiting)).2,
            LineButton::Cancel
        );
        for phase in [
            CompanionPhase::Declined,
            CompanionPhase::TimedOut,
            CompanionPhase::Left,
            CompanionPhase::Lost,
        ] {
            let (text, _, button) = bar_line(&view(phase));
            assert_eq!(Some(text.as_str()), outcome(phase));
            assert_eq!(button, LineButton::Dismiss);
        }
        assert!(bar_line(&view(CompanionPhase::Lost)).1);
    }

    #[test]
    fn devices_say_when_they_were_seen() {
        const MIN: u64 = 60_000;
        let now = 100 * 24 * 60 * MIN;
        let ago = |ms: u64| seen_label(Some(now - ms), now);
        assert_eq!(seen_label(None, now), "Not seen yet");
        assert_eq!(ago(0), "Active now");
        assert_eq!(seen_label(Some(now + MIN), now), "Active now");
        assert_eq!(ago(5 * MIN), "Seen 5 min ago");
        assert_eq!(ago(3 * 60 * MIN), "Seen 3 h ago");
        assert_eq!(ago(72 * 60 * MIN), "Seen 3 days ago");
    }

    #[test]
    fn each_part_switches_itself() {
        for part in Part::ALL {
            let on = part.toggled(CompanionMedia::default());
            assert!(part.of(on));
            assert_eq!(Part::ALL.iter().filter(|other| other.of(on)).count(), 1);
            assert!(!part.label().is_empty() && !part.hint().is_empty());
        }
    }
}

#[cfg(test)]
mod spec;
