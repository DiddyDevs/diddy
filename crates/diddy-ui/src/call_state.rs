//! What the UI knows about calls: which rooms have one running, our own
//! session and who is calling us. Plain data, updated from [`CallEvent`]s and
//! the incoming-call events.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use diddy_core::companion::CompanionView;
use diddy_core::companion_phone::PhoneRoleView;
use diddy_core::settings::NotificationContent;
use diddy_core::{
    CallAudio, CallBlock, CallEndReason, CallEvent, CallFailure, CallNotice, CallParticipant,
    CallSessionView, CallStatus, IncomingCall, IncomingCallKind, KeyProblem, MicProblem,
    ShareSource, SystemSoundState,
};

use crate::audio::AppSound;
use crate::companion_model::{phone_camera, phone_microphone};

mod screen;

/// A button that switches cameras is only there for a camera that is on and has another one
/// to switch to.
pub fn offers_camera_switch(camera_on: bool, cameras: usize) -> bool {
    camera_on && cameras >= 2
}

/// The default is the first camera. A missing saved ID starts again at the first.
pub fn next_camera(devices: &[diddy_core::MediaDevice], chosen: Option<&str>) -> Option<String> {
    if devices.len() < 2 {
        return None;
    }
    let next = match chosen {
        None => 1,
        Some(id) => devices
            .iter()
            .position(|device| device.id == id)
            .map_or(0, |i| (i + 1) % devices.len()),
    };
    Some(devices[next].id.clone())
}

use screen::{CallScreen, Standing};

/// What the prescreen switches mean for the next join, as the previous
/// client's call preferences: microphone, camera and sound start on or off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallPrefs {
    pub microphone: bool,
    pub video: bool,
    pub sound: bool,
}

impl Default for CallPrefs {
    fn default() -> Self {
        Self {
            microphone: true,
            video: false,
            sound: true,
        }
    }
}

impl CallPrefs {
    /// What answering an incoming call starts with: microphone and sound on,
    /// camera off, whatever the last prescreen or call button chose.
    pub const ANSWER: Self = Self {
        microphone: true,
        video: false,
        sound: true,
    };

    /// Answering a video call by its camera button.
    pub const ANSWER_WITH_CAMERA: Self = Self {
        video: true,
        ..Self::ANSWER
    };

    pub fn toggle_microphone(&mut self) {
        self.microphone = !self.microphone;
        self.sound |= self.microphone;
    }

    pub fn toggle_sound(&mut self) {
        self.sound = !self.sound;
        self.microphone &= self.sound;
    }
}

#[derive(Clone, Debug, Default)]
pub struct CallUiState {
    /// Switches of the prescreen and the header's "Start call" menu.
    pub prefs: CallPrefs,
    /// The chat column next to the call view is open.
    pub chat_open: bool,
    /// What covers the chat or list of a phone, see [`CallScreen`]. Elsewhere the call has the
    /// place of the messages.
    screen: Option<CallScreen>,
    /// Matrix IDs of the people in each room's call (rooms without one are absent).
    room_calls: HashMap<String, Vec<String>>,
    /// Why we may not start or join a room's call (rooms where we may are
    /// absent).
    blocked: HashMap<String, CallBlock>,
    /// Our call, including one that broke, until its message is closed.
    pub session: Option<CallSessionView>,
    /// The call we were in last, while the room's list still has its people.
    left: Option<LeftCall>,
    /// A call of ours that just ended by itself, until the user is told.
    over: Option<CallOver>,
    /// A join that failed, or another problem to tell the user about.
    error: Option<CallError>,
    /// The room of the join request in flight.
    joining: Option<String>,
    /// The microphone was on when we deafened, so undeafening restores it.
    mic_before_deafen: bool,
    /// The phone that is camera and microphone of our call (#90).
    pub companion: Option<CompanionView>,
    /// This device as the camera and microphone of the user's computer.
    pub phone_role: PhoneRoleView,
    /// Calls on offer, oldest first, at most one per room.
    incoming: Vec<IncomingCall>,
}

/// A problem with the call of one room, shown in that room's call view.
#[derive(Clone, Debug)]
struct CallError {
    room_id: String,
    message: String,
    /// What failed, if the call says so and not the system or the SDK.
    failure: Option<CallFailure>,
    /// It is about the camera, and over once the camera does what it is told.
    camera: bool,
}

/// A call we are no longer in. The server tells the room only later, and
/// another device of ours may stay in it.
#[derive(Clone, Debug)]
struct LeftCall {
    room_id: String,
    /// Whose names do not make it a call to join: ours, and in a one-to-one
    /// call the other person's, whose device ends it a moment after us.
    users: Vec<String>,
}

/// A call of ours that ended without us leaving it and without a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallOver {
    pub room_id: String,
    pub reason: CallEndReason,
}

/// How much of the UI a new state of our call changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionChange {
    Nothing,
    /// Only who speaks, the reactions and the ping. They change several times a
    /// second and show in the call and the sidebar only.
    Activity,
    More,
}

/// Push to talk normally stays muted, and a companion phone has its own microphone.
pub fn muted_talk_shown(
    session: &CallSessionView,
    push_to_talk: bool,
    phone_microphone: bool,
) -> bool {
    session.talking_muted && !push_to_talk && !phone_microphone
}

/// What differs between the call as it is shown and as it is now.
pub fn session_change(shown: &CallSessionView, now: &CallSessionView) -> SessionChange {
    // Every field is named, so that a new one has to be sorted in here.
    let CallSessionView {
        room_id,
        direct,
        status,
        muted,
        deafened,
        camera_on,
        screen_sharing,
        system_sound,
        watching,
        encrypted,
        participants,
        video,
        notice,
        mic_problem,
        missing_keys,
        unverified_device,
        ping_ms,
        talking_muted,
    } = now;
    let same_video = shown.video.len() == video.len()
        && shown.video.iter().zip(video).all(|(shown, now)| {
            shown.member_id == now.member_id
                && shown.user_id == now.user_id
                && shown.source == now.source
                && shown.is_local == now.is_local
                && shown.slot.same_as(&now.slot)
        });
    let still = |person: &CallParticipant| CallParticipant {
        speaking: false,
        reaction: None,
        ..person.clone()
    };
    let same_people = shown.participants.len() == participants.len()
        && shown
            .participants
            .iter()
            .zip(participants)
            .all(|(shown, now)| shown == now || still(shown) == still(now));
    let same = same_video
        && same_people
        && shown.room_id == *room_id
        && shown.direct == *direct
        && shown.status == *status
        && shown.muted == *muted
        && shown.deafened == *deafened
        && shown.camera_on == *camera_on
        && shown.screen_sharing == *screen_sharing
        && shown.system_sound == *system_sound
        && shown.watching == *watching
        && shown.encrypted == *encrypted
        && shown.notice == *notice
        && shown.mic_problem == *mic_problem
        && shown.missing_keys == *missing_keys
        && shown.unverified_device == *unverified_device
        // Rare, and also on a phone's strips, which do not follow the activity in a call.
        && shown.talking_muted == *talking_muted;
    if !same {
        SessionChange::More
    } else if shown.participants != *participants || shown.ping_ms != *ping_ms {
        SessionChange::Activity
    } else {
        SessionChange::Nothing
    }
}

impl CallUiState {
    /// What `event`, not applied yet, changes on the screen.
    pub fn change(&self, event: &CallEvent) -> SessionChange {
        match (event, &self.session) {
            (CallEvent::Session(Some(now)), Some(shown)) => session_change(shown, now),
            _ => SessionChange::More,
        }
    }

    /// A join of `room_id` was asked for.
    pub fn start_join(&mut self, room_id: &str) {
        self.joining = Some(room_id.to_owned());
        self.left = None;
        self.mic_before_deafen = false;
        self.clear_error();
        if let Some(screen) = self.screen.as_mut().filter(|s| s.room_id == room_id) {
            screen.asked();
        }
    }

    /// Lays the call of `room_id` over the chat or list of a phone. `voice` if the room is there
    /// for calls. To join it from there [`Self::start_join`] comes first: without anybody in the
    /// call there would be nothing to show yet.
    pub fn open_screen(&mut self, room_id: String, voice: bool) {
        if self.screen() != Some(&room_id) {
            let mut screen = CallScreen::new(room_id, voice);
            if self.joining(&screen.room_id) {
                screen.asked();
            }
            self.screen = Some(screen);
            self.settle_screen();
        }
    }

    pub fn close_screen(&mut self) {
        self.screen = None;
    }

    /// The room whose call screen is open.
    pub fn screen(&self) -> Option<&str> {
        self.screen.as_ref().map(|screen| screen.room_id.as_str())
    }

    /// Closes the call screen if its call is over. Has to follow every change of what it shows.
    fn settle_screen(&mut self) {
        let Some(mut screen) = self.screen.take() else {
            return;
        };
        let room_id = &screen.room_id;
        let standing = if self.in_call(room_id) {
            Standing::In
        } else if self.joining(room_id) {
            Standing::Joining
        } else if self.has_problem(room_id) {
            Standing::Broken
        } else {
            Standing::Out {
                others: self.shows_call_view(room_id),
            }
        };
        if screen.follow(standing) {
            self.screen = Some(screen);
        }
    }

    /// Joining the call of `room_id` failed or our call there broke, and the user has not closed
    /// the message.
    pub fn has_problem(&self, room_id: &str) -> bool {
        let ended = |s: &CallSessionView| matches!(s.status, CallStatus::Ended(_));
        self.error_in(room_id).is_some()
            || self
                .session
                .as_ref()
                .is_some_and(|s| s.room_id == room_id && ended(s))
    }

    /// The join of `room_id` ended, with a message if it failed.
    pub fn join_finished(&mut self, room_id: &str, error: Option<String>) {
        // A later join of another room may be in flight by now.
        if self.joining.as_deref() == Some(room_id) {
            self.joining = None;
        }
        if let Some(message) = error {
            // The core has taken its "connecting" session back by now, even
            // if that news has not reached us yet.
            if self
                .session
                .as_ref()
                .is_some_and(|s| s.room_id == room_id && s.status == CallStatus::Connecting)
            {
                self.session = None;
            }
            self.fail(room_id, message);
        }
        self.settle_screen();
    }

    pub fn joining(&self, room_id: &str) -> bool {
        self.joining.as_deref() == Some(room_id)
    }

    pub fn fail(&mut self, room_id: &str, message: String) {
        self.error = Some(CallError {
            room_id: room_id.to_owned(),
            message,
            failure: None,
            camera: false,
        });
    }

    /// The camera of the call of `room_id` did not come on, or another one did not take its
    /// place. Whoever has left by now need not hear about it.
    pub fn camera_failed(&mut self, room_id: &str, message: String) {
        if self.active_room() == Some(room_id) {
            self.fail(room_id, message);
            if let Some(error) = &mut self.error {
                error.camera = true;
            }
        }
    }

    /// Takes back what was said about the camera; other problems stay.
    pub fn clear_camera_error(&mut self) {
        self.error.take_if(|error| error.camera);
    }

    /// A camera that came on, or was turned off, ends what was said about it. One that stopped
    /// by itself does not.
    fn follow_camera(&mut self, now: &CallSessionView) {
        let switched = self
            .session
            .as_ref()
            .is_some_and(|old| old.room_id == now.room_id && old.camera_on != now.camera_on);
        let broke = matches!(
            now.notice,
            Some(CallNotice::CameraStopped | CallNotice::PreviousCameraNotRestarted)
        );
        if switched && !broke {
            self.clear_camera_error();
        }
    }

    /// What the screen of a phone at work for its computer has to say about the call of
    /// `room_id`: an error, or else the call's notice.
    pub fn work_problem(&self, room_id: &str) -> Option<String> {
        self.error_in(room_id).map(str::to_owned).or_else(|| {
            let session = self.session.as_ref().filter(|s| s.room_id == room_id)?;
            session.notice.map(|notice| notice_text(notice).to_owned())
        })
    }

    /// Notes what the error shown in `room_id` was about.
    pub fn explain_error(&mut self, room_id: &str, failure: Option<CallFailure>) {
        if let Some(error) = self.error.as_mut().filter(|e| e.room_id == room_id) {
            error.failure = failure;
        }
    }

    pub fn failure_in(&self, room_id: &str) -> Option<&CallFailure> {
        self.error
            .as_ref()
            .filter(|error| error.room_id == room_id)
            .and_then(|error| error.failure.as_ref())
    }

    pub fn error_in(&self, room_id: &str) -> Option<&str> {
        self.error
            .as_ref()
            .filter(|error| error.room_id == room_id)
            .map(|error| error.message.as_str())
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }

    /// The switches of the call we are in, once it is up: while it is still
    /// connecting there is nothing to switch yet.
    pub fn live_audio(&self) -> Option<CallAudio> {
        self.session
            .as_ref()
            .filter(|s| !matches!(s.status, CallStatus::Connecting | CallStatus::Ended(_)))
            .map(|s| CallAudio {
                muted: s.muted,
                deafened: s.deafened,
            })
    }

    /// Whether our phone's microphone is on, while the microphone button
    /// works the phone.
    pub fn phone_microphone(&self) -> Option<bool> {
        phone_microphone(self.companion.as_ref())
    }

    /// The same for the camera button.
    pub fn phone_camera(&self) -> Option<bool> {
        phone_camera(self.companion.as_ref())
    }

    /// [`Self::live_audio`] as the buttons show it: with the phone's
    /// microphone while they work the phone.
    pub fn shown_audio(&self) -> Option<CallAudio> {
        let audio = self.live_audio()?;
        Some(CallAudio {
            muted: self.phone_microphone().map_or(audio.muted, |on| !on),
            ..audio
        })
    }

    /// The switches after the microphone button in a call: unmuting while
    /// deafened lifts the deafen too.
    pub fn press_microphone(&mut self, now: CallAudio) -> CallAudio {
        self.mic_before_deafen = false;
        CallAudio {
            muted: !now.muted,
            deafened: now.deafened && !now.muted,
        }
    }

    /// The switches after the sound button in a call: deafening mutes the
    /// microphone, and undeafening turns it back on if it was.
    pub fn press_sound(&mut self, now: CallAudio) -> CallAudio {
        if now.deafened {
            let restore = std::mem::take(&mut self.mic_before_deafen);
            CallAudio {
                muted: now.muted && !restore,
                deafened: false,
            }
        } else {
            self.mic_before_deafen = !now.muted;
            CallAudio {
                muted: true,
                deafened: true,
            }
        }
    }

    /// Takes in what the core reports and returns the sounds that tell what
    /// changed in our call.
    pub fn apply(&mut self, event: CallEvent) -> Vec<AppSound> {
        let sounds = self.take_in(event);
        self.settle_screen();
        sounds
    }

    fn take_in(&mut self, event: CallEvent) -> Vec<AppSound> {
        match event {
            CallEvent::RoomCall {
                room_id,
                participants,
            } => {
                // Whoever is off the list is somebody new when they come back.
                if let Some(left) = self.left.as_mut().filter(|left| left.room_id == room_id) {
                    left.users.retain(|user| participants.contains(user));
                }
                if participants.is_empty() {
                    self.room_calls.remove(&room_id);
                } else {
                    self.room_calls.insert(room_id, participants);
                }
                Vec::new()
            }
            CallEvent::RoomCallAccess { rooms } => {
                for (room_id, blocked) in rooms {
                    match blocked {
                        Some(reason) => {
                            self.blocked.insert(room_id, reason);
                        }
                        None => {
                            self.blocked.remove(&room_id);
                        }
                    }
                }
                Vec::new()
            }
            CallEvent::Session(session) => {
                if session.as_ref().is_some_and(|new| {
                    self.is_stale_connecting(new) || self.is_end_of_another_call(new)
                }) {
                    return Vec::new();
                }
                let sounds = session_sounds(self.session.as_ref(), session.as_ref());
                if session.as_ref().is_some_and(|new| {
                    self.session
                        .as_ref()
                        .is_none_or(|old| old.room_id != new.room_id)
                }) {
                    self.clear_error();
                }
                if let Some(now) = session.as_ref() {
                    self.follow_camera(now);
                }
                self.note_end(session.as_ref());
                // A call that is simply over leaves nothing to do in the call
                // view, so the room goes back to its messages. One that broke
                // stays with its message, to join again.
                self.session = session.filter(|s| match s.status {
                    CallStatus::Ended(end) => end.is_failure(),
                    _ => true,
                });
                // Stops the ring without waiting for the core to say so.
                if let Some(room_id) = self.active_room().map(str::to_owned) {
                    self.end_incoming(&room_id);
                }
                sounds
            }
        }
    }

    /// A "connecting" session of a join that has already failed. The core
    /// reports it on another path than the join's answer, so it can arrive
    /// after the failure, and taking it in would hide the error behind an
    /// endless "connecting" (#424). Every join starts with `start_join`, so
    /// a new join of the room is never taken for a stale one.
    fn is_stale_connecting(&self, session: &CallSessionView) -> bool {
        session.status == CallStatus::Connecting
            && !self.joining(&session.room_id)
            && self.error_in(&session.room_id).is_some()
    }

    /// The end of an earlier call that comes after the news of the next one,
    /// which each call reports on its own path.
    fn is_end_of_another_call(&self, session: &CallSessionView) -> bool {
        matches!(session.status, CallStatus::Ended(_))
            && self
                .active_room()
                .is_some_and(|room_id| room_id != session.room_id)
    }

    /// Notes what the call we are in leaves behind if `next` ends it.
    fn note_end(&mut self, next: Option<&CallSessionView>) {
        let live = |s: &&CallSessionView| !matches!(s.status, CallStatus::Ended(_));
        if let Some(next) = next.filter(live)
            && self
                .left
                .as_ref()
                .is_some_and(|left| left.room_id == next.room_id)
        {
            self.left = None;
        }
        let Some(old) = self.session.as_ref().filter(live) else {
            return;
        };
        if next
            .filter(live)
            .is_some_and(|next| next.room_id == old.room_id)
        {
            return;
        }
        let own_user = old.participants.iter().find(|p| p.is_local);
        let own_user = own_user.map(|own| own.user_id.as_str());
        let listed = self.participants_in(&old.room_id).iter();
        self.left = Some(LeftCall {
            room_id: old.room_id.clone(),
            users: listed
                .filter(|user| old.direct || Some(user.as_str()) == own_user)
                .cloned()
                .collect(),
        });
        if let Some(CallStatus::Ended(reason)) = next.map(|next| &next.status)
            && !reason.is_failure()
        {
            self.over = Some(CallOver {
                room_id: old.room_id.clone(),
                reason: *reason,
            });
        }
    }

    /// The call that just ended by itself, once.
    pub fn take_over(&mut self) -> Option<CallOver> {
        self.over.take()
    }

    /// Whether we are ringing somebody, so the ringback should be playing.
    pub fn rings_out(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.status == CallStatus::Ringing)
    }

    /// People currently in `room_id`'s call.
    pub fn participants_in(&self, room_id: &str) -> &[String] {
        self.room_calls.get(room_id).map_or(&[], Vec::as_slice)
    }

    /// Whether `user_id` is in the call of any of our rooms.
    pub fn is_in_a_call(&self, user_id: &str) -> bool {
        let listed = self.room_calls.values().flatten().any(|id| id == user_id);
        let session = self.session.iter().flat_map(|s| &s.participants);
        listed || session.into_iter().any(|p| p.user_id == user_id)
    }

    /// What the room's call button says instead of working, if our power
    /// level does not let us start or join the call. Never for the call we
    /// are in: that button leaves it.
    pub fn call_blocked_in(&self, room_id: &str) -> Option<String> {
        let reason = self
            .blocked
            .get(room_id)
            .filter(|_| !self.in_call(room_id))?;
        Some(diddy_i18n::t!(
            "{{reason}} An admin can allow everybody to call in the room settings.",
            reason = block_text(*reason)
        ))
    }

    /// We are in (or connecting to) the call of `room_id`.
    pub fn in_call(&self, room_id: &str) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.room_id == room_id && !matches!(s.status, CallStatus::Ended(_)))
    }

    /// Whether `room_id` shows its call (prescreen, stage) instead of the
    /// timeline: somebody is in it, we are or are getting in, our call there
    /// broke, or joining it failed. After we leave, our own name in its list
    /// does not count, and in a one-to-one call neither does the other's.
    pub fn shows_call_view(&self, room_id: &str) -> bool {
        !self.others_in(room_id).is_empty()
            || self.session.as_ref().is_some_and(|s| s.room_id == room_id)
            || self.joining(room_id)
            || self.error_in(room_id).is_some()
    }

    /// Who is in the call of `room_id`, each person once, without the names a call of ours left
    /// behind there.
    pub fn others_in(&self, room_id: &str) -> Vec<&str> {
        let left = self.left.as_ref().filter(|left| left.room_id == room_id);
        let mut seen = HashSet::new();
        self.participants_in(room_id)
            .iter()
            .filter(|user| left.is_none_or(|left| !left.users.contains(user)))
            .map(String::as_str)
            .filter(|user| seen.insert(*user))
            .collect()
    }

    /// We are in any call.
    pub fn active_room(&self) -> Option<&str> {
        self.session
            .as_ref()
            .filter(|s| !matches!(s.status, CallStatus::Ended(_)))
            .map(|s| s.room_id.as_str())
    }

    /// Closes the notice of `room_id` that joining failed or the call broke.
    pub fn dismiss(&mut self, room_id: &str) {
        if self.error_in(room_id).is_some() {
            self.clear_error();
        }
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.room_id == room_id && matches!(s.status, CallStatus::Ended(_)))
        {
            self.session = None;
        }
        self.settle_screen();
    }

    pub fn has_video(&self, preview_hidden: bool) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.video.iter().any(|v| !preview_hidden || !is_preview(v)))
    }

    /// Whether a frame has come for the video on screen that is not painted yet.
    pub fn video_news(&self, preview_hidden: bool) -> bool {
        let shown = self.session.iter().flat_map(|session| &session.video);
        shown
            .filter(|video| !preview_hidden || !is_preview(video))
            // Every one is asked, as that is what makes its frame old.
            .fold(false, |news, video| video.slot.take_news() | news)
    }

    pub fn incoming(&self) -> &[IncomingCall] {
        &self.incoming
    }

    /// Shows a call, replacing an earlier one from the same room.
    pub fn add_incoming(&mut self, call: IncomingCall) {
        self.end_incoming(&call.room_id);
        self.incoming.push(call);
    }

    pub fn end_incoming(&mut self, room_id: &str) {
        self.incoming.retain(|call| call.room_id != room_id);
    }

    /// Whether the ringtone should be playing. `alerts_allowed` is false under
    /// Do Not Disturb or with notifications off.
    pub fn should_ring(&self, alerts_allowed: bool) -> bool {
        alerts_allowed
            && self
                .incoming
                .iter()
                .any(|call| call.kind == IncomingCallKind::Ring)
    }
}

/// The sound of a press on the microphone or sound button. Deafening mutes the
/// microphone too, and one sound says both. It belongs to the press, not to the
/// session, which reports the two switches one after the other.
pub fn switch_sound(now: CallAudio, next: CallAudio) -> Option<AppSound> {
    if now.deafened != next.deafened {
        Some(if next.deafened {
            AppSound::Deafen
        } else {
            AppSound::Undeafen
        })
    } else if now.muted != next.muted {
        Some(if next.muted {
            AppSound::Mute
        } else {
            AppSound::Unmute
        })
    } else {
        None
    }
}

fn session_sounds(old: Option<&CallSessionView>, new: Option<&CallSessionView>) -> Vec<AppSound> {
    // A session of another room is a different call.
    let same = old
        .zip(new)
        .is_some_and(|(old, new)| old.room_id == new.room_id);
    let old_status = old.map(|s| &s.status);
    let was_up = matches!(
        old_status,
        Some(CallStatus::Connected | CallStatus::Reconnecting)
    );
    let was_in = was_up || old_status == Some(&CallStatus::Ringing);
    let new_status = new.map(|s| &s.status);
    let now_in = same
        && matches!(
            new_status,
            Some(CallStatus::Ringing | CallStatus::Connected | CallStatus::Reconnecting)
        );

    let mut sounds = Vec::new();
    if was_in && !now_in {
        sounds.extend(match new_status {
            Some(CallStatus::Ended(CallEndReason::Declined)) => Some(AppSound::CallDeclined),
            Some(CallStatus::Ended(CallEndReason::ConnectionLost)) => {
                // Already told when the connection started to fail.
                (old_status != Some(&CallStatus::Reconnecting)).then_some(AppSound::ConnectionLost)
            }
            _ => Some(AppSound::CallLeave),
        });
    }
    if new_status == Some(&CallStatus::Connected) && !(same && was_up) {
        sounds.push(AppSound::CallJoin);
    }

    let (Some(old), Some(new)) = (old, new) else {
        return sounds;
    };
    if !(was_in && now_in) {
        return sounds;
    }
    if new.status == CallStatus::Reconnecting && old.status == CallStatus::Connected {
        sounds.push(AppSound::ConnectionLost);
    }
    if old.camera_on != new.camera_on {
        sounds.push(if new.camera_on {
            AppSound::CameraOn
        } else {
            AppSound::CameraOff
        });
    }
    if old.screen_sharing != new.screen_sharing {
        sounds.push(if new.screen_sharing {
            AppSound::ScreenShareOn
        } else {
            AppSound::ScreenShareOff
        });
    }
    // The list fills while connecting and drops out while reconnecting; only
    // changes of a call that is up are somebody coming or going.
    if old.status == CallStatus::Connected && new.status == CallStatus::Connected {
        let (before, after) = (other_users(old), other_users(new));
        if !after.is_subset(&before) {
            sounds.push(AppSound::ParticipantJoin);
        } else if !before.is_subset(&after) {
            sounds.push(AppSound::ParticipantLeave);
        }
    }
    sounds
}

/// Whether we only ring somebody and nobody else is on the call yet: the
/// screen is then the outgoing-call screen, not a stage of tiles.
pub fn rings_out_alone(session: &CallSessionView) -> bool {
    session.status == CallStatus::Ringing && other_users(session).is_empty()
}

/// Everybody else in the call; our own other devices do not count.
fn other_users(session: &CallSessionView) -> HashSet<&str> {
    let own = session
        .participants
        .iter()
        .find(|p| p.is_local)
        .map(|p| p.user_id.as_str());
    session
        .participants
        .iter()
        .map(|p| p.user_id.as_str())
        .filter(|user| Some(*user) != own)
        .collect()
}

/// Why we may not start or join a room's call, for the user.
pub fn block_text(block: CallBlock) -> &'static str {
    match block {
        CallBlock::Start => diddy_i18n::t!("You need permission to start calls in this room."),
        CallBlock::Join => diddy_i18n::t!("You need permission to join calls in this room."),
    }
}

/// A problem of the running call, for the user.
pub fn notice_text(notice: CallNotice) -> &'static str {
    use CallNotice as N;
    match notice {
        N::NoSpeakers => diddy_i18n::t!("No speakers available: you cannot hear the call."),
        N::CameraStopped => diddy_i18n::t!("The camera stopped. Turn it on to try again."),
        N::PreviousCameraNotRestarted => {
            diddy_i18n::t!("The previous camera could not be restarted.")
        }
        N::ScreenShareEnded => diddy_i18n::t!(
            "The screen share ended: no screen was chosen, or the system stopped the capture."
        ),
        N::UnverifiedDevice => diddy_i18n::t!(
            "This device is not verified, so nobody in the call can hear or see you: calls only exchange keys with verified devices. Verify this device, or turn off \"Only verified devices\" in Settings \u{2192} Calls."
        ),
    }
}

/// What a call could not do, for the user.
pub fn failure_text(failure: &CallFailure) -> String {
    use CallFailure as F;
    let text = match failure {
        F::Unsupported => diddy_i18n::t!("This build of Diddy was made without call support."),
        F::NotInCall => diddy_i18n::t!("You are not in a call."),
        F::CallEnded => diddy_i18n::t!("The call has ended."),
        F::NotConnected => diddy_i18n::t!("The call is not connected."),
        F::Denied(block) => block_text(*block),
        F::NoCallService => {
            diddy_i18n::t!("This homeserver has no call service configured (no LiveKit focus).")
        }
        F::JoinFailed(reason) => {
            return diddy_i18n::t!("Could not join the call: {{reason}}", reason = reason);
        }
        F::RoomStateUnreadable(reason) => {
            return diddy_i18n::t!(
                "could not read the room's call state: {{reason}}",
                reason = reason
            );
        }
        F::PublishMicrophone => diddy_i18n::t!("could not publish the microphone"),
        F::PublishScreenShare => diddy_i18n::t!("could not publish the screen share"),
        F::ScreenCaptureUnavailable => diddy_i18n::t!(
            "Screen capture is not available here (missing permission or display server support)."
        ),
        F::ShareSourceGone => {
            diddy_i18n::t!("That screen or window is not there any more. Choose another one.")
        }
        F::SoundboardDeafened => diddy_i18n::t!("Undeafen to use the soundboard."),
        F::ClipEmpty => diddy_i18n::t!("The clip has no audio."),
        F::ClipPlaying => diddy_i18n::t!("A soundboard clip is already playing."),
        F::ClipCooldown => diddy_i18n::t!("Wait a second between clips."),
        F::NoCamera => diddy_i18n::t!("No camera found."),
        F::CameraList => diddy_i18n::t!("Could not list cameras"),
        F::CameraStart => diddy_i18n::t!("Could not start the camera"),
        F::CameraSelection => diddy_i18n::t!("Invalid camera selection"),
        F::CameraVideo => diddy_i18n::t!("The camera stopped delivering usable video"),
        F::CameraPublish => diddy_i18n::t!("Could not publish camera video"),
        F::CameraSend => diddy_i18n::t!("Could not send camera video"),
        #[cfg(target_os = "ios")]
        F::CameraPermission => diddy_i18n::t!("Allow Diddy to use the camera in the Settings app."),
        #[cfg(not(target_os = "ios"))]
        F::CameraPermission => diddy_i18n::t!(
            "Allow Diddy to use the camera in System Settings → Privacy & Security → Camera."
        ),
        F::CameraPlatform => diddy_i18n::t!("Camera capture is unavailable on this platform."),
        F::AudioDeviceGone => {
            diddy_i18n::t!("The selected audio device is no longer available.")
        }
        F::SystemSoundStopped => diddy_i18n::t!("The sound capture stopped."),
        F::SystemSoundUnsupported => {
            diddy_i18n::t!("Sharing the system sound is not available on this system.")
        }
        F::SystemSoundNeedsMacos => {
            diddy_i18n::t!("Sharing the system sound needs macOS 14.2 or later.")
        }
        F::NoSoundServer => {
            diddy_i18n::t!("No PulseAudio or PipeWire sound server was found.")
        }
        F::HandBeforeJoining => {
            diddy_i18n::t!("You can raise your hand once you are in the call.")
        }
        F::HandsDisabled => diddy_i18n::t!("Raised hands are turned off in this call."),
        F::RaiseHand(reason) => {
            return diddy_i18n::t!("Could not raise your hand: {{reason}}", reason = reason);
        }
        F::LowerHand(reason) => {
            return diddy_i18n::t!("Could not lower your hand: {{reason}}", reason = reason);
        }
        F::ReactBeforeJoining => diddy_i18n::t!("You can react once you are in the call."),
        F::ReactionsDisabled => diddy_i18n::t!("Reactions are turned off in this call."),
        F::SendReaction(reason) => {
            return diddy_i18n::t!("Could not send your reaction: {{reason}}", reason = reason);
        }
    };
    text.to_owned()
}

/// `error` with its causes, `failure` among them worded for the user; the
/// rest is what the system or the SDK said.
fn with_failure_worded(error: String, failure: Option<&CallFailure>) -> String {
    match failure {
        Some(failure) => error.replacen(&failure.to_string(), &failure_text(failure), 1),
        None => error,
    }
}

/// What to show for a call command that failed.
pub fn error_text(error: &anyhow::Error) -> String {
    with_failure_worded(format!("{error:#}"), error.downcast_ref())
}

/// Why a call ended, for the user.
pub fn end_text(reason: CallEndReason) -> &'static str {
    use CallEndReason as R;
    match reason {
        R::Over => diddy_i18n::t!("The call ended."),
        R::EverybodyLeft => diddy_i18n::t!("The call is over: everybody left."),
        R::Declined => diddy_i18n::t!("The call was declined."),
        R::Unanswered => diddy_i18n::t!("Nobody answered."),
        R::Closed => diddy_i18n::t!("The call was closed by a room admin."),
        R::NotStarted => diddy_i18n::t!("The call could not be started."),
        R::ConnectionLost => diddy_i18n::t!("The connection to the call server was lost."),
        R::Refused => diddy_i18n::t!("The call server refused the connection."),
        R::Unreachable => diddy_i18n::t!("Could not connect to the call server."),
        R::Unsupported => {
            diddy_i18n::t!("This homeserver does not support calls (no LiveKit token endpoint).")
        }
    }
}

/// What a toast says about a call that is over. Nothing if everybody left
/// while its room is on screen: the messages there say who hung up.
pub fn over_text(reason: CallEndReason, room_on_screen: bool) -> Option<&'static str> {
    (reason != CallEndReason::EverybodyLeft || !room_on_screen).then(|| end_text(reason))
}

/// What a press on the button that shares the screen does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharePress {
    Start,
    Stop,
    /// Nothing can record the screen: a share would stay black until it gave up.
    NoRecorder,
}

/// `ask` has the system ask the user, where only the system can record the screen, and answers
/// whether there is anything to record it with.
pub fn press_share(sharing: bool, ask: Option<impl FnOnce() -> bool>) -> SharePress {
    if sharing {
        SharePress::Stop
    } else if ask.is_none_or(|ask| ask()) {
        SharePress::Start
    } else {
        SharePress::NoRecorder
    }
}

/// A screen or window under the name the picker gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareEntry {
    pub source: ShareSource,
    pub name: String,
}

/// What the picker of a share offers, screens apart from windows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShareEntries {
    pub screens: Vec<ShareEntry>,
    pub windows: Vec<ShareEntry>,
}

/// Names what can be shared, in the order the system lists it. Screens are counted, as many have
/// no name; a window without one cannot be told from others and is left out.
pub fn share_entries(sources: Vec<ShareSource>) -> ShareEntries {
    let mut entries = ShareEntries::default();
    for source in sources {
        let title = source.title.trim();
        if source.is_window {
            if !title.is_empty() {
                let name = title.to_owned();
                entries.windows.push(ShareEntry { source, name });
            }
            continue;
        }
        let number = entries.screens.len() + 1;
        let name = if title.is_empty() {
            diddy_i18n::t!("Screen {{number}}", number = number)
        } else {
            diddy_i18n::t!(
                "Screen {{number}} ({{name}})",
                number = number,
                name = title
            )
        };
        entries.screens.push(ShareEntry { source, name });
    }
    entries
}

/// Whether there is nothing left to choose a share for in the picker opened for the call of
/// `room_id`: the call is over or another one has taken its place, or the screen is shared.
pub fn picker_closes(session: Option<&CallSessionView>, room_id: &str) -> bool {
    session.is_none_or(|session| {
        session.room_id != room_id
            || session.screen_sharing
            || matches!(session.status, CallStatus::Ended(_))
    })
}

/// Why the screen of a phone cannot be shared, see [`SharePress::NoRecorder`].
pub fn no_recorder_text() -> &'static str {
    diddy_i18n::t!(
        "Diddy cannot record the screen: it was installed without its extension for that. Install Diddy again and keep its extensions."
    )
}

/// The button that leaves the call. While a ring is out, leaving withdraws it,
/// so it reads "Cancel".
pub fn leave_label(status: &CallStatus) -> &'static str {
    match status {
        CallStatus::Ringing => diddy_i18n::t!("Cancel"),
        _ => diddy_i18n::t!("Leave"),
    }
}

/// Whether our own hand is up, as our roster entry says.
pub fn own_hand_raised(session: &CallSessionView) -> bool {
    session
        .participants
        .iter()
        .any(|p| p.is_local && p.hand_raised)
}

/// Whether our own reaction still shows: the next one is ignored until then.
pub fn own_reaction_showing(session: &CallSessionView) -> bool {
    session
        .participants
        .iter()
        .any(|p| p.is_local && p.reaction.is_some())
}

/// The row of the reactions menu that raises or lowers our hand.
pub fn hand_label(raised: bool) -> &'static str {
    if raised {
        diddy_i18n::t!("Lower hand")
    } else {
        diddy_i18n::t!("Raise hand")
    }
}

/// The hint above the call bar about a microphone that does not work.
pub fn mic_problem_text(problem: MicProblem) -> &'static str {
    match problem {
        MicProblem::Blocked => diddy_i18n::t!("Windows blocks the microphone for desktop apps"),
        MicProblem::Denied => diddy_i18n::t!("Diddy may not use the microphone"),
        MicProblem::Busy => {
            diddy_i18n::t!("The microphone does not open. Another app may be using it")
        }
        MicProblem::Missing => diddy_i18n::t!("No microphone found"),
        MicProblem::Processing => {
            diddy_i18n::t!("Audio processing stopped: plain microphone, no noise filter")
        }
    }
}

/// The system's page where the microphone can be allowed, for the problems it
/// solves. `os` as in `std::env::consts::OS`; Linux has no such page.
pub fn mic_settings_url(problem: MicProblem, os: &str) -> Option<&'static str> {
    if !matches!(problem, MicProblem::Blocked | MicProblem::Denied) {
        return None;
    }
    match os {
        "windows" => Some("ms-settings:privacy-microphone"),
        "macos" => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
        }
        _ => None,
    }
}

/// The line above the bar about the sound of our screen share, and whether it
/// is a warning.
pub fn system_sound_line(sound: &SystemSoundState) -> Option<(String, bool)> {
    match sound {
        SystemSoundState::Off => None,
        SystemSoundState::Sharing => Some((
            diddy_i18n::t!("Sharing your system sound (without Diddy itself)").to_owned(),
            false,
        )),
        SystemSoundState::Failed { why, failure } => Some((
            diddy_i18n::t!(
                "Sharing without sound: {{why}}",
                why = with_failure_worded(why.clone(), failure.as_ref())
            ),
            true,
        )),
    }
}

pub fn is_preview(stream: &diddy_core::VideoStream) -> bool {
    stream.is_local && stream.source == diddy_core::VideoSource::ScreenShare
}

/// The local capture is independent of subscriptions to remote shares.
pub fn local_preview(session: &CallSessionView, hidden: bool) -> Option<&diddy_core::VideoStream> {
    if hidden {
        return None;
    }
    session.video.iter().find(|stream| is_preview(stream))
}

/// Somebody else's screen share, as the stage shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageShare {
    pub member_id: String,
    pub user_id: String,
    /// We chose to watch it; otherwise its tile only offers to.
    pub watched: bool,
}

/// The screen shares of the others, in the order of the roster. A share is
/// listed from the moment it starts, watched or not.
pub fn stage_shares(session: &CallSessionView) -> Vec<StageShare> {
    session
        .participants
        .iter()
        .filter(|p| p.screen_sharing && !p.is_local)
        .map(|p| StageShare {
            member_id: p.member_id.clone(),
            user_id: p.user_id.clone(),
            watched: session.watching.contains(&p.member_id),
        })
        .collect()
}

/// The name tag of `name`'s screen share.
pub fn share_label(name: &str) -> String {
    diddy_i18n::t!("{{name}}’s Stream", name = name)
}

/// What the tile of a share we do not watch yet says.
pub fn share_offer(name: &str) -> String {
    diddy_i18n::t!("{{name}} is sharing their screen", name = name)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamZoom {
    pub scale: f32,
    pub x: f32,
    pub y: f32,
}

impl Default for StreamZoom {
    /// The whole picture.
    fn default() -> Self {
        Self {
            scale: 1.,
            x: 0.,
            y: 0.,
        }
    }
}

const ZOOM_MAX: f32 = 8.;
/// One step of the zoom buttons and keys.
const ZOOM_STEP: f32 = 1.25;
/// Closer to 1 than this is not zoomed: wheel steps do not land on 1 exactly.
const ZOOM_SNAP: f32 = 1.01;

impl StreamZoom {
    /// Within 100 % to 800 %, with the picture covering the whole tile.
    fn clamped(scale: f32, x: f32, y: f32) -> Self {
        if !(scale.is_finite() && x.is_finite() && y.is_finite()) || scale < ZOOM_SNAP {
            return Self::default();
        }
        let scale = scale.min(ZOOM_MAX);
        Self {
            scale,
            x: x.clamp(1. - scale, 0.),
            y: y.clamp(1. - scale, 0.),
        }
    }

    pub fn is_zoomed(self) -> bool {
        self.scale > 1.
    }

    pub fn is_at_max(self) -> bool {
        self.scale >= ZOOM_MAX
    }

    /// Zoomed by `factor` so that what is at (`px`, `py`), from 0 to 1 across
    /// the tile, stays there.
    pub fn zoomed_at(self, factor: f32, px: f32, py: f32) -> Self {
        if !factor.is_finite() || factor <= 0. {
            return self;
        }
        let scale = (self.scale * factor).clamp(1., ZOOM_MAX);
        // The point under the pointer, in the picture's own coordinates.
        let (cx, cy) = ((px - self.x) / self.scale, (py - self.y) / self.scale);
        Self::clamped(scale, px - cx * scale, py - cy * scale)
    }

    pub fn stepped_in(self) -> Self {
        self.zoomed_at(ZOOM_STEP, 0.5, 0.5)
    }

    pub fn stepped_out(self) -> Self {
        self.zoomed_at(1. / ZOOM_STEP, 0.5, 0.5)
    }

    /// Moved by (`dx`, `dy`), fractions of the tile.
    pub fn panned(self, dx: f32, dy: f32) -> Self {
        Self::clamped(self.scale, self.x + dx, self.y + dy)
    }

    pub fn percent(self) -> u32 {
        (self.scale * 100.).round() as u32
    }

    /// The tooltip of the percentage, which resets the zoom.
    pub fn reset_hint(self) -> &'static str {
        if self.is_zoomed() {
            diddy_i18n::t!("Reset zoom")
        } else {
            diddy_i18n::t!("Scroll or pinch to zoom")
        }
    }
}

/// The zoom factor of a turn of the wheel by `pixels`; up zooms in. With Ctrl
/// held it is a trackpad pinch, whose steps are small and count for more.
pub fn wheel_zoom_factor(pixels: f32, pinch: bool) -> f32 {
    if !pixels.is_finite() {
        return 1.;
    }
    let per_pixel = if pinch { 0.01 } else { 0.002 };
    (pixels.clamp(-200., 200.) * per_pixel).exp()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKey {
    ZoomIn,
    ZoomOut,
    ResetZoom,
    ToggleFullScreen,
    /// Back one step: out of full screen, else out of the large view.
    Back,
}

/// What a key does while a stream is shown large. `key` is the key's name or
/// the character it types; `shortcut` says Ctrl, Alt or the platform key is
/// held, which leaves it to the app's shortcuts.
pub fn stream_key(key: &str, shortcut: bool) -> Option<StreamKey> {
    if shortcut {
        return None;
    }
    match key {
        "+" | "=" => Some(StreamKey::ZoomIn),
        "-" => Some(StreamKey::ZoomOut),
        "0" => Some(StreamKey::ResetZoom),
        "f" | "F" => Some(StreamKey::ToggleFullScreen),
        "escape" => Some(StreamKey::Back),
        _ => None,
    }
}

/// How long the pointer rests before the controls over a full screen stream
/// hide.
const CONTROLS_HIDE_AFTER: Duration = Duration::from_millis(2500);

pub fn stream_controls_hidden(full_screen: bool, resting: Duration) -> bool {
    full_screen && resting >= CONTROLS_HIDE_AFTER
}

/// Whether a click on the large stream goes back to the grid. Not at the end
/// of a drag, and not while zoomed in or full screen: leave that first.
pub fn click_closes_stream(dragged: bool, full_screen: bool, zoom: StreamZoom) -> bool {
    !dragged && !full_screen && !zoom.is_zoomed()
}

/// The lock in the call panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallLock {
    /// The call is not encrypted, as its room is not.
    NotEncrypted,
    /// Encrypted, and everyone's key has arrived.
    Encrypted,
    /// Encrypted, but the keys of this many people's devices are still missing.
    KeysMissing(usize),
    /// Encrypted, and the keys of this many devices were refused; `why` is
    /// the first one's reason.
    KeysRefused { count: usize, why: KeyProblem },
}

impl CallLock {
    pub fn of(session: &CallSessionView) -> Self {
        let refusals = || {
            session
                .participants
                .iter()
                .filter_map(|p| p.key_problem)
                .filter(|problem| problem.is_refusal())
        };
        match (session.encrypted, session.missing_keys) {
            (false, _) => Self::NotEncrypted,
            (true, missing) => match refusals().next() {
                Some(why) => Self::KeysRefused {
                    count: refusals().count(),
                    why,
                },
                None if missing == 0 => Self::Encrypted,
                None => Self::KeysMissing(missing),
            },
        }
    }

    /// How many devices the lock counts, if any.
    pub fn count(self) -> Option<usize> {
        match self {
            Self::NotEncrypted | Self::Encrypted => None,
            Self::KeysMissing(count) | Self::KeysRefused { count, .. } => Some(count),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::NotEncrypted => diddy_i18n::t!("Not encrypted"),
            Self::Encrypted => diddy_i18n::t!("End-to-end encrypted"),
            Self::KeysMissing(_) => diddy_i18n::t!("Encrypted, keys missing"),
            Self::KeysRefused { .. } => diddy_i18n::t!("Encrypted, keys refused"),
        }
    }

    pub fn explanation(self) -> String {
        match self {
            Self::NotEncrypted => {
                diddy_i18n::t!("This room is not encrypted, so the call is not either.").to_owned()
            }
            Self::Encrypted => diddy_i18n::t!(
                "Only the devices in this call can hear and see it. Everyone’s key has arrived."
            ).to_owned(),
            Self::KeysMissing(1) => diddy_i18n::t!(
                "Only the devices in this call can hear and see it. Waiting for the key of 1 device; until it arrives you cannot hear or see it."
            ).to_owned(),
            Self::KeysMissing(count) => diddy_i18n::t!(
                "Only the devices in this call can hear and see it. Waiting for the keys of {{count}} devices; until they arrive you cannot hear or see them.",
                count = count
            ).to_owned(),
            Self::KeysRefused { count: 1, why } => diddy_i18n::t!(
                "Only the devices in this call can hear and see it. The key of 1 device was refused. {{why}}",
                why = key_problem_explanation(why)
            ).to_owned(),
            Self::KeysRefused { count, why } => diddy_i18n::t!(
                "Only the devices in this call can hear and see it. The keys of {{count}} devices were refused. {{why}}",
                count = count,
                why = key_problem_explanation(why)
            ).to_owned(),
        }
    }
}

/// The hint that this device is not verified, while the call works anyway
/// and the user has not said "OK" to it.
pub fn unverified_device_hint(session: &CallSessionView, dismissed: bool) -> Option<&'static str> {
    (session.unverified_device && !dismissed).then_some(diddy_i18n::t!(
        "This device is not verified. Most people in the call can hear and see you, but not those who accept only verified devices or who verified you before. Verify it in Settings → Devices."
    ))
}

/// What a person's tile says after their name when we cannot hear or see
/// them.
pub fn key_problem_label(problem: KeyProblem) -> &'static str {
    match problem {
        KeyProblem::Undecryptable => diddy_i18n::t!("No key"),
        KeyProblem::NotEncrypted => diddy_i18n::t!("Not encrypted"),
        KeyProblem::NotVerified => diddy_i18n::t!("Not verified"),
        KeyProblem::NotTrusted => diddy_i18n::t!("Not trusted"),
        KeyProblem::Refused => diddy_i18n::t!("Key refused"),
    }
}

/// Why we cannot hear or see someone, and what helps.
pub fn key_problem_explanation(problem: KeyProblem) -> &'static str {
    match problem {
        KeyProblem::Undecryptable => diddy_i18n::t!(
            "Their key has not reached this device, or it does not decrypt what they send. It usually arrives within seconds; if not, they can leave and join again."
        ),
        KeyProblem::NotEncrypted => diddy_i18n::t!(
            "They send unencrypted audio or video into this encrypted call, so it is not played."
        ),
        KeyProblem::NotVerified => diddy_i18n::t!(
            "Their device is not verified, and “Only verified devices” is on in Settings → Calls: you cannot hear or see each other. Ask them to verify their device, or turn the setting off and join again."
        ),
        KeyProblem::NotTrusted => diddy_i18n::t!(
            "Their key was refused: you verified this person, but their identity changed since or they joined from a device they did not verify, or this device could not tell which of their devices sent it. Check who they are and verify them again; if they just signed in, they can leave and join again."
        ),
        KeyProblem::Refused => diddy_i18n::t!(
            "Their key failed the checks (it was not encrypted, or came from another device than the one in the call) and was refused."
        ),
    }
}

/// The signal bars of the call panel: how many of the three are lit, and
/// whether the connection is poor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    pub bars: u8,
    pub poor: bool,
}

pub fn call_signal(status: &CallStatus, ping_ms: Option<u32>) -> Signal {
    let bars = match (status, ping_ms) {
        (CallStatus::Reconnecting, _) => 1,
        // Dim until there is something to show.
        (_, None) => 0,
        (_, Some(ms)) if ms < 100 => 3,
        (_, Some(ms)) if ms < 250 => 2,
        _ => 1,
    };
    Signal {
        bars,
        poor: bars == 1,
    }
}

/// The tooltip of the signal bars.
pub fn ping_label(ping_ms: Option<u32>) -> String {
    ping_ms.map_or_else(
        || diddy_i18n::t!("Measuring ping").to_owned(),
        |ms| diddy_i18n::t!("Ping {{ms}} ms", ms = ms),
    )
}

fn incoming_kind(call: &IncomingCall) -> &'static str {
    if call.video {
        diddy_i18n::t!("Incoming video call")
    } else {
        diddy_i18n::t!("Incoming call")
    }
}

/// Title and subtitle of the incoming call banner. In a one-to-one chat the
/// caller is the title and the subtitle only names the kind; in a group the
/// room is the title and the subtitle names who is calling.
pub fn incoming_text(call: &IncomingCall) -> (String, String) {
    match (call.kind, call.room_name.as_deref().map(str::trim)) {
        (IncomingCallKind::Notify, Some(room)) if !room.is_empty() && room != call.caller_name => (
            room.to_owned(),
            if call.video {
                diddy_i18n::t!("{{caller}} started a video call", caller = call.caller_name)
            } else {
                diddy_i18n::t!("{{caller}} is calling", caller = call.caller_name)
            },
        ),
        _ => (call.caller_name.clone(), incoming_kind(call).to_owned()),
    }
}

/// Whether "Answer" on the incoming call banner of `room_id` joins right
/// away. While we are in another call it only opens the room, whose prescreen
/// warns that joining ends that call: one click must not drop the call we
/// are in.
pub fn answer_joins(active_room: Option<&str>, room_id: &str) -> bool {
    active_room.is_none_or(|active| active == room_id)
}

/// Whether the banner of `call` has a button that answers with the camera on:
/// only where the caller shows theirs, and where one click joins (`joins`, see
/// [`answer_joins`]). The usual button never turns the camera on.
pub fn answers_with_camera(call: &IncomingCall, joins: bool) -> bool {
    diddy_core::CAMERA_CAPTURE_AVAILABLE && call.video && joins
}

/// The banner's subtitle while answering would end the call we are in.
pub const ANSWER_ENDS_CALL: &str = diddy_i18n::t_mark!("Answering ends your current call");

/// The line of the header's Start Call menu while we are in another call.
pub const START_ENDS_CALL: &str =
    diddy_i18n::t_mark!("Starting a call here ends your current one.");

/// Title and body of the system notification, worded like message ones: without a name if the
/// user wants none there.
pub fn incoming_notification(
    call: &IncomingCall,
    content: NotificationContent,
) -> (String, String) {
    let title = match &call.room_name {
        _ if content == NotificationContent::Minimal => "Diddy".to_owned(),
        Some(room) => diddy_i18n::t!(
            "{{caller}} — {{room}}",
            caller = call.caller_name,
            room = room
        ),
        None => call.caller_name.clone(),
    };
    let body = match call.kind {
        IncomingCallKind::Ring => incoming_kind(call),
        IncomingCallKind::Notify if call.video => diddy_i18n::t!("Started a video call"),
        IncomingCallKind::Notify => diddy_i18n::t!("Started a call"),
    };
    (title, body.to_owned())
}

#[cfg(test)]
mod spec;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(super) const ROOM: &str = "!dm:x";
    pub(super) const ME: &str = "@me:x";

    pub(super) fn report(status: Option<CallStatus>) -> CallEvent {
        CallEvent::Session(status.map(|status| {
            let mut view = session(ROOM, status);
            view.direct = true;
            if view.status == CallStatus::Connected {
                view.participants = vec![person(ME, true)];
            }
            view
        }))
    }

    pub(crate) fn session(room: &str, status: CallStatus) -> CallSessionView {
        CallSessionView {
            room_id: room.to_owned(),
            status,
            muted: false,
            deafened: false,
            camera_on: false,
            screen_sharing: false,
            system_sound: SystemSoundState::Off,
            watching: Default::default(),
            encrypted: true,
            participants: Vec::new(),
            video: Vec::new(),
            notice: None,
            talking_muted: false,
            mic_problem: None,
            missing_keys: 0,
            direct: false,
            unverified_device: false,
            ping_ms: None,
        }
    }

    #[test]
    fn muted_talk_redraws_all_and_is_said_only_for_the_regular_microphone() {
        let mut shown = session("!a", CallStatus::Connected);
        shown.muted = true;
        assert!(!muted_talk_shown(&shown, false, false));
        let mut now = shown.clone();
        now.talking_muted = true;
        assert_eq!(session_change(&shown, &now), SessionChange::More);
        assert_eq!(session_change(&now, &shown), SessionChange::More);
        assert!(muted_talk_shown(&now, false, false));
        assert!(!muted_talk_shown(&now, true, false));
        assert!(!muted_talk_shown(&now, false, true));
    }

    #[test]
    fn speaking_and_the_ping_change_little_of_the_ui() {
        let person = person("@ava:x", false);
        let mut shown = session("!a", CallStatus::Connected);
        shown.participants.push(person);
        let changed = |change: &dyn Fn(&mut CallSessionView)| {
            let mut now = shown.clone();
            change(&mut now);
            session_change(&shown, &now)
        };
        assert_eq!(changed(&|_| ()), SessionChange::Nothing);
        assert_eq!(
            changed(&|now| now.participants[0].speaking = true),
            SessionChange::Activity
        );
        assert_eq!(
            changed(&|now| now.participants[0].reaction = Some("👍".into())),
            SessionChange::Activity
        );
        assert_eq!(
            changed(&|now| now.ping_ms = Some(20)),
            SessionChange::Activity
        );
        // Together with anything else it is more than that.
        let muted = |now: &mut CallSessionView| {
            now.participants[0].speaking = true;
            now.participants[0].mic_muted = true;
        };
        assert_eq!(changed(&muted), SessionChange::More);
        assert_eq!(changed(&|now| now.muted = true), SessionChange::More);
        assert_eq!(
            changed(&|now| now.participants.clear()),
            SessionChange::More
        );

        let mut state = CallUiState::default();
        let event = CallEvent::Session(Some(shown.clone()));
        assert_eq!(state.change(&event), SessionChange::More, "a new call");
        state.apply(event.clone());
        assert_eq!(state.change(&event), SessionChange::Nothing);
        assert_eq!(state.change(&CallEvent::Session(None)), SessionChange::More);
    }

    #[test]
    fn the_call_button_says_why_it_is_blocked() {
        let mut state = CallUiState::default();
        let access = |blocked: Option<CallBlock>| CallEvent::RoomCallAccess {
            rooms: vec![("!a".into(), blocked)],
        };
        state.apply(access(Some(CallBlock::Start)));
        assert_eq!(
            state.call_blocked_in("!a").as_deref(),
            Some(
                "You need permission to start calls in this room. An admin can allow \
                 everybody to call in the room settings."
            )
        );
        assert_eq!(state.call_blocked_in("!b"), None);
        state.apply(access(None));
        assert_eq!(state.call_blocked_in("!a"), None);
    }

    #[test]
    fn a_batch_of_call_access_is_the_same_as_one_room_at_a_time() {
        // The later entry of a room wins, and a room not named keeps its own.
        let changes = [
            ("!a", Some(CallBlock::Start)),
            ("!b", Some(CallBlock::Join)),
            ("!c", Some(CallBlock::Start)),
            ("!a", None),
            ("!b", Some(CallBlock::Start)),
        ];
        let access = |changes: &[(&str, Option<CallBlock>)]| CallEvent::RoomCallAccess {
            rooms: changes
                .iter()
                .map(|(room, blocked)| ((*room).to_owned(), *blocked))
                .collect(),
        };
        let mut batched = CallUiState::default();
        batched.apply(access(&changes));
        let mut single = CallUiState::default();
        for change in changes {
            single.apply(access(&[change]));
        }
        assert_eq!(batched.blocked, single.blocked);
        assert_eq!(batched.call_blocked_in("!a"), None);
        assert_eq!(batched.call_blocked_in("!b"), batched.call_blocked_in("!c"));
        assert!(batched.call_blocked_in("!c").is_some());
    }

    #[test]
    fn the_prescreen_couples_microphone_and_sound() {
        let mut prefs = CallPrefs::default();
        prefs.toggle_sound();
        assert!(!prefs.sound && !prefs.microphone);
        prefs.toggle_sound();
        assert!(prefs.sound && !prefs.microphone);
        prefs.toggle_sound();
        prefs.toggle_microphone();
        assert!(prefs.sound && prefs.microphone);
    }

    #[test]
    fn deafening_in_a_call_mutes_until_undeafened() {
        let audio = |muted, deafened| CallAudio { muted, deafened };
        let mut state = CallUiState::default();
        assert_eq!(state.press_sound(audio(false, false)), audio(true, true));
        assert_eq!(state.press_sound(audio(true, true)), audio(false, false));
        // A microphone that was off stays off.
        assert_eq!(state.press_sound(audio(true, false)), audio(true, true));
        assert_eq!(state.press_sound(audio(true, true)), audio(true, false));
        // Unmuting lifts the deafen.
        assert_eq!(
            state.press_microphone(audio(true, true)),
            audio(false, false)
        );
        assert_eq!(
            state.press_microphone(audio(false, false)),
            audio(true, false)
        );
    }

    #[test]
    fn there_are_switches_only_while_the_call_is_up() {
        let mut state = CallUiState::default();
        assert_eq!(state.live_audio(), None);
        for (status, up) in [
            (CallStatus::Connecting, false),
            (CallStatus::Ringing, true),
            (CallStatus::Connected, true),
            (CallStatus::Reconnecting, true),
            (CallStatus::Ended(CallEndReason::ConnectionLost), false),
        ] {
            state.apply(CallEvent::Session(Some(session("!a:x", status))));
            assert_eq!(state.live_audio().is_some(), up);
        }
    }

    #[test]
    fn room_calls_come_and_go() {
        let mut state = CallUiState::default();
        state.apply(CallEvent::RoomCall {
            room_id: "!a:x".into(),
            participants: vec!["@u:x".into()],
        });
        assert_eq!(state.participants_in("!a:x"), ["@u:x"]);
        state.apply(CallEvent::RoomCall {
            room_id: "!a:x".into(),
            participants: Vec::new(),
        });
        assert!(state.participants_in("!a:x").is_empty());
    }

    #[test]
    fn a_broken_call_is_not_active_and_stays_until_dismissed() {
        let mut state = CallUiState::default();
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connected,
        ))));
        assert!(state.in_call("!a:x") && state.active_room() == Some("!a:x"));
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Ended(CallEndReason::ConnectionLost),
        ))));
        assert!(!state.in_call("!a:x") && state.active_room().is_none());
        assert!(state.session.is_some(), "the notice stays visible");
        state.dismiss("!other:x");
        assert!(state.session.is_some());
        state.dismiss("!a:x");
        assert!(state.session.is_none());
        assert!(!state.shows_call_view("!a:x"), "back to the timeline");
    }

    #[test]
    fn a_call_that_is_over_gives_the_room_back_to_its_messages() {
        for reason in [
            CallEndReason::EverybodyLeft,
            CallEndReason::Declined,
            CallEndReason::Unanswered,
            CallEndReason::Closed,
            CallEndReason::Over,
        ] {
            let mut state = CallUiState::default();
            state.apply(CallEvent::Session(Some(session(
                "!a:x",
                CallStatus::Connected,
            ))));
            let end = CallEvent::Session(Some(session("!a:x", CallStatus::Ended(reason))));
            state.apply(end.clone());
            assert!(!state.shows_call_view("!a:x"), "{reason:?}");
            let over = CallOver {
                room_id: "!a:x".into(),
                reason,
            };
            assert_eq!(state.take_over(), Some(over));
            // The user is told once, even if the end is reported twice.
            state.apply(end);
            assert_eq!(state.take_over(), None);
        }
    }

    #[test]
    fn our_own_name_does_not_keep_the_call_view_after_we_left() {
        let listed = |users: &[&str]| CallEvent::RoomCall {
            room_id: "!a:x".into(),
            participants: users.iter().map(|&user| user.to_owned()).collect(),
        };
        let mut up = session("!a:x", CallStatus::Connected);
        up.participants = vec![person("@me:x", true)];
        let mut state = CallUiState::default();
        state.apply(listed(&["@a:x", "@me:x"]));
        state.apply(CallEvent::Session(Some(up)));
        state.apply(CallEvent::Session(None));
        assert!(state.shows_call_view("!a:x"), "the others can be joined");
        state.apply(listed(&["@me:x"]));
        assert!(!state.shows_call_view("!a:x"));
        // Once the room knows that we left, our name is another device again.
        state.apply(listed(&[]));
        state.apply(listed(&["@me:x"]));
        assert!(state.shows_call_view("!a:x"));
    }

    #[test]
    fn hanging_up_a_one_to_one_call_brings_the_messages_back() {
        let listed = |users: &[&str]| CallEvent::RoomCall {
            room_id: "!a:x".into(),
            participants: users.iter().map(|&user| user.to_owned()).collect(),
        };
        let mut up = session("!a:x", CallStatus::Connected);
        up.direct = true;
        up.participants = vec![person("@me:x", true), person("@a:x", false)];
        let mut state = CallUiState::default();
        state.apply(listed(&["@a:x", "@me:x"]));
        state.apply(CallEvent::Session(Some(up)));
        state.apply(CallEvent::Session(None));
        assert!(!state.shows_call_view("!a:x"));
        // The other person's device takes a moment to notice.
        state.apply(listed(&["@a:x"]));
        assert!(!state.shows_call_view("!a:x"));
        // They call again.
        state.apply(listed(&[]));
        state.apply(listed(&["@a:x"]));
        assert!(state.shows_call_view("!a:x"));
    }

    #[test]
    fn a_late_end_does_not_take_the_next_call_away() {
        let mut state = CallUiState::default();
        state.apply(CallEvent::Session(Some(session(
            "!b:x",
            CallStatus::Connecting,
        ))));
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Ended(CallEndReason::EverybodyLeft),
        ))));
        assert_eq!(state.active_room(), Some("!b:x"));
        assert_eq!(state.take_over(), None);
    }

    #[test]
    fn a_toast_says_what_the_messages_on_screen_do_not() {
        assert_eq!(over_text(CallEndReason::EverybodyLeft, true), None);
        assert_eq!(
            over_text(CallEndReason::EverybodyLeft, false),
            Some("The call is over: everybody left.")
        );
        assert_eq!(
            over_text(CallEndReason::Unanswered, true),
            Some("Nobody answered.")
        );
    }

    #[test]
    fn a_failed_join_stays_visible_in_its_room() {
        let mut state = CallUiState::default();
        state.start_join("!a:x");
        assert!(state.joining("!a:x") && state.shows_call_view("!a:x"));
        assert!(!state.joining("!b:x") && !state.shows_call_view("!b:x"));
        // The core takes its "connecting" session back before it answers.
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connecting,
        ))));
        state.apply(CallEvent::Session(None));
        state.join_finished("!a:x", Some("no call service".into()));
        assert!(!state.joining("!a:x") && state.shows_call_view("!a:x"));
        assert_eq!(state.error_in("!a:x"), Some("no call service"));
        assert_eq!(state.error_in("!b:x"), None);
        state.dismiss("!a:x");
        assert!(!state.shows_call_view("!a:x"));
    }

    #[test]
    fn a_late_connecting_session_does_not_hide_a_failed_join() {
        let mut state = CallUiState::default();
        state.start_join("!a:x");
        // The join's answer comes before the core's own events.
        state.join_finished("!a:x", Some("no call service".into()));
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connecting,
        ))));
        state.apply(CallEvent::Session(None));
        assert_eq!(state.error_in("!a:x"), Some("no call service"));
        assert!(state.session.is_none());
        assert!(state.shows_call_view("!a:x"));
    }

    #[test]
    fn next_camera_cycles_from_default_and_recovers_a_missing_choice() {
        let devices = ["a", "b", "c"].map(|id| diddy_core::MediaDevice {
            id: id.into(),
            name: id.into(),
        });
        for (len, chosen, want) in [
            (0, None, None),
            (1, None, None),
            (1, Some("a"), None),
            (2, None, Some("b")),
            (2, Some("b"), Some("a")),
            (3, None, Some("b")),
            (3, Some("a"), Some("b")),
            (3, Some("b"), Some("c")),
            (3, Some("c"), Some("a")),
            (3, Some("gone"), Some("a")),
        ] {
            assert_eq!(next_camera(&devices[..len], chosen).as_deref(), want);
        }
    }

    #[test]
    fn a_camera_that_does_not_come_on_is_told_in_the_call() {
        let mut state = CallUiState::default();
        state.start_join("!a:x");
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connected,
        ))));
        state.join_finished("!a:x", None);
        state.camera_failed("!a:x", "No camera found.".into());
        assert_eq!(state.error_in("!a:x"), Some("No camera found."));
        assert_eq!(state.active_room(), Some("!a:x"), "the call goes on");

        // Hung up while the camera was starting.
        let mut state = CallUiState::default();
        state.camera_failed("!a:x", "You are not in a call.".into());
        assert_eq!(state.error_in("!a:x"), None);
    }

    /// In a call with the camera as `on` says and this notice.
    fn with_camera(state: &mut CallUiState, on: bool, notice: Option<CallNotice>) {
        let mut now = session("!a:x", CallStatus::Connected);
        now.camera_on = on;
        now.notice = notice;
        state.apply(CallEvent::Session(Some(now)));
    }

    #[test]
    fn a_camera_that_works_again_ends_its_error() {
        let mut state = CallUiState::default();
        with_camera(&mut state, false, None);
        state.camera_failed("!a:x", "No camera found.".into());
        // News of something else.
        with_camera(&mut state, false, None);
        assert_eq!(state.error_in("!a:x"), Some("No camera found."));
        with_camera(&mut state, true, None);
        assert_eq!(state.error_in("!a:x"), None);

        state.camera_failed("!a:x", "Could not start the camera".into());
        with_camera(&mut state, false, None);
        assert_eq!(state.error_in("!a:x"), None, "turned off");

        with_camera(&mut state, true, None);
        state.camera_failed("!a:x", "Could not start the camera".into());
        let stopped = Some(CallNotice::PreviousCameraNotRestarted);
        with_camera(&mut state, false, stopped);
        assert!(state.error_in("!a:x").is_some(), "it went off by itself");
        state.clear_camera_error();
        assert_eq!(state.error_in("!a:x"), None);
    }

    #[test]
    fn the_camera_takes_back_no_other_error() {
        let mut state = CallUiState::default();
        with_camera(&mut state, false, None);
        state.fail("!a:x", "could not publish the screen share".into());
        with_camera(&mut state, true, None);
        state.clear_camera_error();
        assert_eq!(
            state.error_in("!a:x"),
            Some("could not publish the screen share")
        );
    }

    #[test]
    fn a_phone_at_work_is_told_the_error_before_the_notice_of_its_call() {
        let mut state = CallUiState::default();
        assert_eq!(state.work_problem("!a:x"), None);
        with_camera(&mut state, true, None);
        assert_eq!(state.work_problem("!a:x"), None);
        for notice in [
            CallNotice::CameraStopped,
            CallNotice::PreviousCameraNotRestarted,
        ] {
            with_camera(&mut state, false, Some(notice));
            assert_eq!(
                state.work_problem("!a:x").as_deref(),
                Some(notice_text(notice))
            );
            // Another room's call.
            assert_eq!(state.work_problem("!b:x"), None);
        }
        state.camera_failed("!a:x", "No camera found.".into());
        assert_eq!(
            state.work_problem("!a:x").as_deref(),
            Some("No camera found.")
        );
    }

    #[test]
    fn a_switch_button_needs_a_camera_that_is_on_and_a_second_one() {
        for (cameras, offered) in [(0, false), (1, false), (2, true)] {
            assert_eq!(offers_camera_switch(true, cameras), offered, "{cameras}");
            assert!(!offers_camera_switch(false, cameras), "{cameras}");
        }
    }

    #[test]
    fn a_failed_join_drops_its_connecting_session() {
        let mut state = CallUiState::default();
        state.start_join("!a:x");
        // The core's "no session" overtook its "connecting" one.
        state.apply(CallEvent::Session(None));
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connecting,
        ))));
        state.join_finished("!a:x", Some("no call service".into()));
        assert!(state.session.is_none(), "no endless connecting");
        assert_eq!(state.error_in("!a:x"), Some("no call service"));
    }

    #[test]
    fn a_new_join_after_a_failure_connects() {
        let mut state = CallUiState::default();
        state.start_join("!a:x");
        state.join_finished("!a:x", Some("no call service".into()));
        state.start_join("!a:x");
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connecting,
        ))));
        assert!(state.session.is_some());
        assert_eq!(state.error_in("!a:x"), None);
    }

    #[test]
    fn an_older_join_does_not_end_a_newer_one() {
        let mut state = CallUiState::default();
        state.start_join("!a:x");
        state.start_join("!b:x");
        state.join_finished("!a:x", None);
        assert!(state.joining("!b:x"));
    }

    fn incoming(room: &str, kind: IncomingCallKind) -> IncomingCall {
        IncomingCall {
            room_id: room.to_owned(),
            kind,
            caller_id: "@alice:x".to_owned(),
            caller_name: "Alice".to_owned(),
            caller_avatar_url: None,
            room_name: (kind == IncomingCallKind::Notify).then(|| "Design".to_owned()),
            video: false,
            expires_at: web_time::SystemTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn it_rings_while_any_direct_call_is_waiting() {
        let mut state = CallUiState::default();
        state.add_incoming(incoming("!group:x", IncomingCallKind::Notify));
        assert!(!state.should_ring(true), "group calls do not ring");
        state.add_incoming(incoming("!dm:x", IncomingCallKind::Ring));
        assert!(state.should_ring(true));
        assert!(!state.should_ring(false), "Do Not Disturb");
        assert_eq!(state.incoming().len(), 2, "still shown");
        state.end_incoming("!dm:x");
        assert!(!state.should_ring(true));
    }

    #[test]
    fn a_room_has_one_incoming_call() {
        let mut state = CallUiState::default();
        state.add_incoming(incoming("!a:x", IncomingCallKind::Notify));
        state.add_incoming(incoming("!a:x", IncomingCallKind::Ring));
        assert_eq!(state.incoming().len(), 1);
        assert_eq!(state.incoming()[0].kind, IncomingCallKind::Ring);
    }

    #[test]
    fn joining_takes_the_call_off_offer() {
        let mut state = CallUiState::default();
        state.add_incoming(incoming("!a:x", IncomingCallKind::Ring));
        state.add_incoming(incoming("!b:x", IncomingCallKind::Ring));
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connecting,
        ))));
        assert_eq!(state.incoming().len(), 1);
        assert_eq!(state.incoming()[0].room_id, "!b:x");
    }

    #[test]
    fn incoming_calls_are_worded_by_kind() {
        let ring = incoming("!a:x", IncomingCallKind::Ring);
        assert_eq!(
            incoming_notification(&ring, NotificationContent::Full),
            ("Alice".into(), "Incoming call".into())
        );
        let group = incoming("!b:x", IncomingCallKind::Notify);
        assert_eq!(
            incoming_notification(&group, NotificationContent::SenderAndRoom),
            ("Alice — Design".into(), "Started a call".into())
        );
        for call in [ring, group] {
            let (title, _) = incoming_notification(&call, NotificationContent::Minimal);
            assert_eq!(title, "Diddy", "no name on the lock screen");
        }
    }

    #[test]
    fn the_banner_names_the_caller_in_a_dm_and_the_room_in_a_group() {
        let ring = incoming("!a:x", IncomingCallKind::Ring);
        assert_eq!(
            incoming_text(&ring),
            ("Alice".into(), "Incoming call".into())
        );
        let group = incoming("!b:x", IncomingCallKind::Notify);
        assert_eq!(
            incoming_text(&group),
            ("Design".into(), "Alice is calling".into())
        );
    }

    #[test]
    fn a_video_call_says_so() {
        let mut ring = incoming("!a:x", IncomingCallKind::Ring);
        let mut group = incoming("!b:x", IncomingCallKind::Notify);
        (ring.video, group.video) = (true, true);
        assert_eq!(incoming_text(&ring).1, "Incoming video call");
        assert_eq!(incoming_text(&group).1, "Alice started a video call");
        let body = |call| incoming_notification(call, NotificationContent::Full).1;
        assert_eq!(body(&ring), "Incoming video call");
        assert_eq!(body(&group), "Started a video call");
    }

    #[test]
    fn only_a_video_call_can_be_answered_with_the_camera() {
        let voice = incoming("!a:x", IncomingCallKind::Ring);
        let video = IncomingCall {
            video: true,
            ..voice.clone()
        };
        assert!(!answers_with_camera(&voice, true));
        assert_eq!(
            answers_with_camera(&video, true),
            diddy_core::CAMERA_CAPTURE_AVAILABLE
        );
        // The click only opens the room, where the prescreen has the switch.
        assert!(!answers_with_camera(&video, false));
        let answers = [CallPrefs::ANSWER, CallPrefs::ANSWER_WITH_CAMERA];
        assert_eq!(answers.map(|prefs| prefs.video), [false, true]);
    }

    #[test]
    fn answering_never_drops_another_call_on_one_click() {
        assert!(answer_joins(None, "!b:x"));
        assert!(answer_joins(Some("!b:x"), "!b:x"));
        assert!(!answer_joins(Some("!a:x"), "!b:x"));
    }

    #[test]
    fn a_call_view_shows_while_somebody_is_in_the_call() {
        let mut state = CallUiState::default();
        assert!(!state.shows_call_view("!a:x"));
        state.apply(CallEvent::RoomCall {
            room_id: "!a:x".into(),
            participants: vec!["@u:x".into()],
        });
        assert!(state.shows_call_view("!a:x"));
        assert!(!state.shows_call_view("!b:x"));
    }

    #[test]
    fn a_ringing_call_reads_calling_and_cancels() {
        let ringing = session("!a:x", CallStatus::Ringing);
        assert_eq!(leave_label(&ringing.status), "Cancel");
        assert_eq!(leave_label(&CallStatus::Connected), "Leave");
        let mut state = CallUiState::default();
        state.apply(CallEvent::Session(Some(ringing)));
        assert!(state.in_call("!a:x"), "a ring is a call we are in");
    }

    #[test]
    fn a_new_session_clears_an_old_error() {
        let mut state = CallUiState::default();
        state.fail("!a:x", "failed".into());
        // A bare "connecting" one is the leftover of the failed join.
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Ringing,
        ))));
        assert_eq!(state.error_in("!a:x"), None);
    }

    pub(crate) fn person(user_id: &str, is_local: bool) -> CallParticipant {
        CallParticipant {
            member_id: format!("{user_id}:{is_local}"),
            user_id: user_id.to_owned(),
            device_id: None,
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

    #[test]
    fn our_hand_is_read_from_our_own_entry() {
        let mut call = session("!a:x", CallStatus::Connected);
        let mut other = person("@b:x", false);
        other.hand_raised = true;
        call.participants = vec![person("@a:x", true), other];
        assert!(!own_hand_raised(&call));
        call.participants[0].hand_raised = true;
        assert!(own_hand_raised(&call));
        assert_eq!(hand_label(false), "Raise hand");
        assert_eq!(hand_label(true), "Lower hand");
    }

    #[test]
    fn our_reaction_is_read_from_our_own_entry() {
        let mut call = session("!a:x", CallStatus::Connected);
        let mut other = person("@b:x", false);
        other.reaction = Some("\u{1f44f}".to_owned());
        call.participants = vec![person("@a:x", true), other];
        assert!(!own_reaction_showing(&call));
        call.participants[0].reaction = Some("\u{1f389}".to_owned());
        assert!(own_reaction_showing(&call));
    }

    #[test]
    fn joining_and_leaving_sound_once() {
        let at = |status| session("!a:x", status);
        let mut state = CallUiState::default();
        let mut step = |status| state.apply(CallEvent::Session(Some(at(status))));
        assert_eq!(step(CallStatus::Connecting), []);
        assert_eq!(step(CallStatus::Connected), [AppSound::CallJoin]);
        assert_eq!(step(CallStatus::Connected), []);
        assert_eq!(step(CallStatus::Reconnecting), [AppSound::ConnectionLost]);
        assert_eq!(step(CallStatus::Connected), []);
        assert_eq!(state.apply(CallEvent::Session(None)), [AppSound::CallLeave]);
        assert_eq!(state.apply(CallEvent::Session(None)), []);
    }

    #[test]
    fn a_call_that_ends_by_itself_says_why() {
        let up = session("!a:x", CallStatus::Connected);
        let lost = session("!a:x", CallStatus::Reconnecting);
        let ringing = session("!a:x", CallStatus::Ringing);
        let ended = |reason| session("!a:x", CallStatus::Ended(reason));
        let sounds =
            |old: &CallSessionView, new: &CallSessionView| session_sounds(Some(old), Some(new));
        assert_eq!(
            sounds(&ringing, &ended(CallEndReason::Declined)),
            [AppSound::CallDeclined]
        );
        assert_eq!(
            sounds(&up, &ended(CallEndReason::ConnectionLost)),
            [AppSound::ConnectionLost]
        );
        assert_eq!(sounds(&lost, &ended(CallEndReason::ConnectionLost)), []);
        assert_eq!(
            sounds(&up, &ended(CallEndReason::EverybodyLeft)),
            [AppSound::CallLeave]
        );
        assert_eq!(sounds(&ringing, &up), [AppSound::CallJoin]);
        // A join that failed never was a call.
        assert_eq!(
            sounds(
                &session("!a:x", CallStatus::Connecting),
                &ended(CallEndReason::Refused)
            ),
            []
        );
    }

    #[test]
    fn one_sound_per_press_and_deafen_speaks_for_the_microphone() {
        let audio = |muted, deafened| CallAudio { muted, deafened };
        let (on, muted, deaf) = (audio(false, false), audio(true, false), audio(true, true));
        assert_eq!(switch_sound(on, muted), Some(AppSound::Mute));
        assert_eq!(switch_sound(muted, on), Some(AppSound::Unmute));
        assert_eq!(switch_sound(on, deaf), Some(AppSound::Deafen));
        assert_eq!(switch_sound(deaf, on), Some(AppSound::Undeafen));
        assert_eq!(switch_sound(deaf, muted), Some(AppSound::Undeafen));
        assert_eq!(switch_sound(on, on), None);
    }

    #[test]
    fn each_microphone_problem_has_the_previous_clients_words() {
        for (problem, text) in [
            (
                MicProblem::Blocked,
                "Windows blocks the microphone for desktop apps",
            ),
            (MicProblem::Denied, "Diddy may not use the microphone"),
            (
                MicProblem::Busy,
                "The microphone does not open. Another app may be using it",
            ),
            (MicProblem::Missing, "No microphone found"),
        ] {
            assert_eq!(mic_problem_text(problem), text);
        }
        assert!(mic_problem_text(MicProblem::Processing).starts_with("Audio processing stopped"));
    }

    #[test]
    fn the_privacy_settings_are_offered_where_they_help() {
        for problem in [MicProblem::Blocked, MicProblem::Denied] {
            assert_eq!(
                mic_settings_url(problem, "windows"),
                Some("ms-settings:privacy-microphone")
            );
            assert!(
                mic_settings_url(problem, "macos")
                    .is_some_and(|url| url.ends_with("Privacy_Microphone"))
            );
            assert_eq!(mic_settings_url(problem, "linux"), None);
        }
        for problem in [
            MicProblem::Busy,
            MicProblem::Missing,
            MicProblem::Processing,
        ] {
            assert_eq!(mic_settings_url(problem, "windows"), None);
        }
    }

    #[test]
    fn the_call_says_whether_the_share_carries_sound() {
        assert_eq!(system_sound_line(&SystemSoundState::Off), None);
        let (text, warning) = system_sound_line(&SystemSoundState::Sharing).expect("a line");
        assert_eq!(text, "Sharing your system sound (without Diddy itself)");
        assert!(!warning);
        let failed = SystemSoundState::Failed {
            why: "No sound server.".into(),
            failure: None,
        };
        let (text, warning) = system_sound_line(&failed).expect("a line");
        assert_eq!(text, "Sharing without sound: No sound server.");
        assert!(warning);
    }

    #[test]
    fn a_failure_keeps_what_caused_it() {
        let error = anyhow::anyhow!("device busy").context(CallFailure::CameraStart);
        assert_eq!(
            error_text(&error),
            "Could not start the camera: device busy"
        );
        let denied = anyhow::Error::new(CallFailure::Denied(CallBlock::Join));
        assert_eq!(
            error_text(&denied),
            "You need permission to join calls in this room."
        );
    }

    /// The share was started all the same, and its tile waited for a stream that could not come.
    #[test]
    fn a_screen_that_nothing_can_record_is_not_shared() {
        assert_eq!(press_share(false, Some(|| false)), SharePress::NoRecorder);
        assert_eq!(press_share(false, Some(|| true)), SharePress::Start);
        assert_eq!(press_share(false, None::<fn() -> bool>), SharePress::Start);
    }

    #[test]
    fn stopping_a_share_does_not_ask_for_the_screen_again() {
        let ask = || -> bool { panic!("the dialog of the system opened") };
        assert_eq!(press_share(true, Some(ask)), SharePress::Stop);
    }

    fn source(id: u64, title: &str, is_window: bool) -> ShareSource {
        ShareSource {
            id,
            title: title.to_owned(),
            is_window,
        }
    }

    #[test]
    fn screens_are_counted_and_windows_without_a_name_left_out() {
        let entries = share_entries(vec![
            source(5, "", false),
            source(2, "HDMI-1", false),
            source(9, "Editor", true),
            source(7, "  ", true),
            source(8, "", true),
            source(3, "Terminal", true),
        ]);
        let names = |entries: &[ShareEntry]| -> Vec<(u64, String)> {
            entries
                .iter()
                .map(|entry| (entry.source.id, entry.name.clone()))
                .collect()
        };
        assert_eq!(
            names(&entries.screens),
            [
                (5, "Screen 1".to_owned()),
                (2, "Screen 2 (HDMI-1)".to_owned())
            ]
        );
        assert_eq!(
            names(&entries.windows),
            [(9, "Editor".to_owned()), (3, "Terminal".to_owned())]
        );
    }

    #[test]
    fn the_picker_closes_when_there_is_nothing_left_to_choose_for() {
        assert!(picker_closes(None, ROOM));
        for status in [
            CallStatus::Connecting,
            CallStatus::Ringing,
            CallStatus::Connected,
            CallStatus::Reconnecting,
        ] {
            assert!(!picker_closes(Some(&session(ROOM, status)), ROOM));
        }
        let ended = session(ROOM, CallStatus::Ended(CallEndReason::Over));
        assert!(picker_closes(Some(&ended), ROOM));
        let other = session("!other:x", CallStatus::Connected);
        assert!(picker_closes(Some(&other), ROOM));
        let mut sharing = session(ROOM, CallStatus::Connected);
        sharing.screen_sharing = true;
        assert!(picker_closes(Some(&sharing), ROOM));
    }

    #[test]
    fn hiding_the_preview_leaves_remote_subscriptions_alone() {
        use diddy_core::{FrameSlot, VideoSource, VideoStream};
        let mut call = session("!r:x", CallStatus::Connected);
        for (member, source) in [
            ("amy", VideoSource::ScreenShare),
            ("me", VideoSource::Camera),
            ("me", VideoSource::ScreenShare),
        ] {
            call.video.push(VideoStream {
                member_id: member.into(),
                user_id: member.into(),
                is_local: member == "me",
                source,
                slot: FrameSlot::new(),
            });
        }
        assert!(
            local_preview(&call, false)
                .unwrap()
                .slot
                .same_as(&call.video[2].slot)
        );
        assert!(local_preview(&call, true).is_none());
        let preview = call.video.pop().unwrap();
        assert!(local_preview(&call, false).is_none());
        let mut state = CallUiState {
            session: Some(call.clone()),
            ..Default::default()
        };
        assert!(state.has_video(true));
        call.video = vec![preview];
        state.session = Some(call);
        assert!(state.has_video(false));
        assert!(!state.has_video(true));
    }

    #[test]
    fn the_stage_lists_the_others_shares_and_which_we_watch() {
        let participant = |member: &str, is_local, screen_sharing| CallParticipant {
            member_id: member.to_owned(),
            user_id: format!("@{member}:x"),
            device_id: None,
            is_local,
            connected: true,
            speaking: false,
            mic_muted: false,
            camera_on: false,
            screen_sharing,
            hand_raised: false,
            reaction: None,
            key_problem: None,
        };
        let mut call = session("!r:x", CallStatus::Connected);
        call.participants = vec![
            participant("me", true, true),
            participant("amy", false, true),
            participant("bob", false, false),
            participant("cat", false, true),
        ];
        call.watching.insert("cat".to_owned());
        // A choice left over for somebody who is not sharing shows nothing.
        call.watching.insert("bob".to_owned());
        let shares: Vec<_> = stage_shares(&call)
            .into_iter()
            .map(|share| (share.member_id, share.watched))
            .collect();
        assert_eq!(
            shares,
            [("amy".to_owned(), false), ("cat".to_owned(), true)]
        );
    }

    #[test]
    fn the_lock_follows_the_encryption_and_the_missing_keys() {
        let mut call = session("!r:x", CallStatus::Connected);
        assert_eq!(CallLock::of(&call), CallLock::Encrypted);
        call.missing_keys = 2;
        assert_eq!(CallLock::of(&call), CallLock::KeysMissing(2));
        call.encrypted = false;
        assert_eq!(CallLock::of(&call), CallLock::NotEncrypted);
    }

    #[test]
    fn a_refused_key_turns_the_lock_and_says_why() {
        let mut call = session("!r:x", CallStatus::Connected);
        let mut bob = person("@b:x", false);
        bob.key_problem = Some(KeyProblem::Undecryptable);
        call.participants = vec![person("@a:x", true), bob.clone()];
        call.missing_keys = 1;
        // Not arrived yet is not refused.
        assert_eq!(CallLock::of(&call), CallLock::KeysMissing(1));

        bob.key_problem = Some(KeyProblem::NotVerified);
        let mut cat = person("@c:x", false);
        cat.key_problem = Some(KeyProblem::NotTrusted);
        call.participants = vec![person("@a:x", true), bob, cat];
        call.missing_keys = 2;
        let lock = CallLock::of(&call);
        assert_eq!(
            lock,
            CallLock::KeysRefused {
                count: 2,
                why: KeyProblem::NotVerified
            }
        );
        assert_eq!(lock.count(), Some(2));
        assert_eq!(lock.title(), "Encrypted, keys refused");
        assert!(
            lock.explanation()
                .contains("The keys of 2 devices were refused.")
        );
        assert!(lock.explanation().contains("Only verified devices"));

        call.encrypted = false;
        assert_eq!(CallLock::of(&call), CallLock::NotEncrypted);
    }

    #[test]
    fn an_unverified_device_is_hinted_at_until_dismissed() {
        let mut call = session("!r:x", CallStatus::Connected);
        assert_eq!(unverified_device_hint(&call, false), None);
        call.unverified_device = true;
        assert!(
            unverified_device_hint(&call, false)
                .is_some_and(|hint| hint.contains("Settings \u{2192} Devices"))
        );
        assert_eq!(unverified_device_hint(&call, true), None);
    }

    #[test]
    fn every_key_problem_has_a_label_and_an_explanation() {
        for problem in [
            KeyProblem::Undecryptable,
            KeyProblem::NotEncrypted,
            KeyProblem::NotVerified,
            KeyProblem::NotTrusted,
            KeyProblem::Refused,
        ] {
            assert!(!key_problem_label(problem).is_empty());
            assert!(key_problem_explanation(problem).ends_with('.'));
        }
        assert_eq!(key_problem_label(KeyProblem::NotVerified), "Not verified");
        assert!(
            key_problem_explanation(KeyProblem::NotVerified).contains("Settings \u{2192} Calls")
        );
        assert_eq!(
            CallLock::KeysRefused {
                count: 1,
                why: KeyProblem::Refused
            }
            .explanation(),
            format!(
                "Only the devices in this call can hear and see it. The key of 1 device was \
                 refused. {}",
                key_problem_explanation(KeyProblem::Refused)
            )
        );
    }

    #[test]
    fn the_lock_says_how_many_keys_are_missing() {
        assert_eq!(CallLock::KeysMissing(1).title(), "Encrypted, keys missing");
        assert!(
            CallLock::KeysMissing(1)
                .explanation()
                .contains("the key of 1 device; until it arrives")
        );
        assert!(
            CallLock::KeysMissing(3)
                .explanation()
                .contains("the keys of 3 devices; until they arrive")
        );
        assert_eq!(CallLock::NotEncrypted.title(), "Not encrypted");
        assert!(
            CallLock::Encrypted
                .explanation()
                .ends_with("key has arrived.")
        );
    }

    #[test]
    fn a_share_is_named_after_its_owner() {
        assert_eq!(share_label("Amy"), "Amy\u{2019}s Stream");
        assert_eq!(share_offer("Amy"), "Amy is sharing their screen");
    }

    /// Where the point of the picture at (`cx`, `cy`) is on the tile.
    fn on_tile(zoom: StreamZoom, cx: f32, cy: f32) -> (f32, f32) {
        (zoom.x + cx * zoom.scale, zoom.y + cy * zoom.scale)
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let zoom = StreamZoom::default().zoomed_at(2., 0.25, 0.75);
        assert_eq!(zoom.percent(), 200);
        let (x, y) = on_tile(zoom, 0.25, 0.75);
        assert!(close(x, 0.25) && close(y, 0.75));
        // Zooming back out lands on the whole picture again.
        assert_eq!(zoom.zoomed_at(0.5, 0.9, 0.1), StreamZoom::default());
    }

    #[test]
    fn the_zoom_stops_at_100_and_800_percent() {
        let mut zoom = StreamZoom::default();
        assert_eq!(zoom.stepped_out(), zoom);
        for _ in 0..30 {
            zoom = zoom.stepped_in();
        }
        assert_eq!(zoom.percent(), 800);
        assert!(zoom.is_at_max());
        // A hair above 100 % is not zoomed.
        assert!(!StreamZoom::default().zoomed_at(1.005, 0.5, 0.5).is_zoomed());
        for broken in [f32::NAN, f32::INFINITY, 0., -1.] {
            assert_eq!(zoom.zoomed_at(broken, 0.5, 0.5), zoom);
        }
    }

    #[test]
    fn dragging_never_shows_beyond_the_pictures_edges() {
        let zoom = StreamZoom::default().zoomed_at(2., 0.5, 0.5);
        let far = zoom.panned(5., 5.);
        assert_eq!((far.x, far.y), (0., 0.));
        let other = zoom.panned(-5., -5.);
        assert_eq!((other.x, other.y), (-1., -1.));
        let a_bit = zoom.panned(0.1, 0.);
        assert!(close(a_bit.x, -0.4) && close(a_bit.y, -0.5));
        // Not zoomed, there is nothing to move.
        assert_eq!(
            StreamZoom::default().panned(0.3, 0.3),
            StreamZoom::default()
        );
    }

    #[test]
    fn the_wheel_zooms_in_upwards_and_a_pinch_counts_for_more() {
        assert!(wheel_zoom_factor(100., false) > 1.);
        assert!(wheel_zoom_factor(-100., false) < 1.);
        assert_eq!(wheel_zoom_factor(0., false), 1.);
        assert!(wheel_zoom_factor(10., true) > wheel_zoom_factor(10., false));
        assert_eq!(
            wheel_zoom_factor(10_000., false),
            wheel_zoom_factor(200., false),
            "one event cannot jump to the limit"
        );
        assert_eq!(wheel_zoom_factor(f32::NAN, false), 1.);
    }

    #[test]
    fn the_stream_keys_are_plus_minus_zero_f_and_escape() {
        assert_eq!(stream_key("+", false), Some(StreamKey::ZoomIn));
        assert_eq!(stream_key("=", false), Some(StreamKey::ZoomIn));
        assert_eq!(stream_key("-", false), Some(StreamKey::ZoomOut));
        assert_eq!(stream_key("0", false), Some(StreamKey::ResetZoom));
        assert_eq!(stream_key("f", false), Some(StreamKey::ToggleFullScreen));
        assert_eq!(stream_key("escape", false), Some(StreamKey::Back));
        assert_eq!(stream_key("a", false), None);
        assert_eq!(stream_key("f", true), None, "Ctrl+F stays the app's");
    }

    #[test]
    fn controls_hide_only_in_full_screen_after_a_rest() {
        let long = Duration::from_secs(3);
        assert!(stream_controls_hidden(true, long));
        assert!(!stream_controls_hidden(true, Duration::from_secs(1)));
        assert!(!stream_controls_hidden(false, long));
    }

    #[test]
    fn a_click_closes_the_large_stream_only_when_nothing_else_is_going_on() {
        let whole = StreamZoom::default();
        assert!(click_closes_stream(false, false, whole));
        assert!(!click_closes_stream(true, false, whole));
        assert!(!click_closes_stream(false, true, whole));
        assert!(!click_closes_stream(false, false, whole.stepped_in()));
        assert_eq!(whole.reset_hint(), "Scroll or pinch to zoom");
        assert_eq!(whole.stepped_in().reset_hint(), "Reset zoom");
    }

    #[test]
    fn the_bars_follow_the_ping() {
        let bars = |ping| call_signal(&CallStatus::Connected, ping).bars;
        assert_eq!(bars(None), 0);
        assert_eq!(bars(Some(40)), 3);
        assert_eq!(bars(Some(100)), 2);
        assert_eq!(bars(Some(249)), 2);
        assert_eq!(bars(Some(250)), 1);
        assert!(call_signal(&CallStatus::Connected, Some(900)).poor);
        assert!(!call_signal(&CallStatus::Connected, Some(40)).poor);
        assert_eq!(
            call_signal(&CallStatus::Reconnecting, Some(40)),
            Signal {
                bars: 1,
                poor: true
            }
        );
        assert_eq!(ping_label(None), "Measuring ping");
        assert_eq!(ping_label(Some(42)), "Ping 42 ms");
    }

    #[test]
    fn camera_and_screen_share_sound_when_they_change() {
        let up = session("!a:x", CallStatus::Connected);
        let mut on = up.clone();
        (on.camera_on, on.screen_sharing) = (true, true);
        assert_eq!(
            session_sounds(Some(&up), Some(&on)),
            [AppSound::CameraOn, AppSound::ScreenShareOn]
        );
        assert_eq!(
            session_sounds(Some(&on), Some(&up)),
            [AppSound::CameraOff, AppSound::ScreenShareOff]
        );
    }

    #[test]
    fn others_coming_and_going_sound_but_our_own_devices_do_not() {
        let call = |users: &[(&str, bool)]| {
            let mut call = session("!a:x", CallStatus::Connected);
            call.participants = users.iter().map(|(id, local)| person(id, *local)).collect();
            call
        };
        let alone = call(&[("@me:x", true)]);
        let two = call(&[("@me:x", true), ("@bob:x", false)]);
        let phone = call(&[("@me:x", true), ("@me:x", false)]);
        let sounds =
            |old: &CallSessionView, new: &CallSessionView| session_sounds(Some(old), Some(new));
        assert_eq!(sounds(&alone, &two), [AppSound::ParticipantJoin]);
        assert_eq!(sounds(&two, &alone), [AppSound::ParticipantLeave]);
        assert_eq!(sounds(&alone, &phone), []);
        // The list filling up as the call connects is nobody joining.
        let mut connecting = alone.clone();
        connecting.status = CallStatus::Connecting;
        assert_eq!(sounds(&connecting, &two), [AppSound::CallJoin]);
    }

    #[test]
    fn the_ringback_plays_while_we_ring_somebody() {
        let mut state = CallUiState::default();
        for (status, rings) in [
            (CallStatus::Connecting, false),
            (CallStatus::Ringing, true),
            (CallStatus::Connected, false),
        ] {
            state.apply(CallEvent::Session(Some(session("!a:x", status))));
            assert_eq!(state.rings_out(), rings);
        }
    }

    #[test]
    fn a_ring_nobody_answered_is_the_outgoing_call_screen() {
        let mut ringing = session("!a:x", CallStatus::Ringing);
        assert!(rings_out_alone(&ringing));
        ringing.participants = vec![person("@me:x", true), person("@me:x", false)];
        // Our own other device does not pick up for us.
        assert!(rings_out_alone(&ringing));
        ringing.participants.push(person("@you:x", false));
        assert!(!rings_out_alone(&ringing));
        let mut connected = session("!a:x", CallStatus::Connected);
        connected.participants = vec![person("@me:x", true)];
        assert!(!rings_out_alone(&connected));
    }
}
