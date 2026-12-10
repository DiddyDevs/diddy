//! What the UI knows about calls: which rooms have one running, our own
//! session and who is calling us. Plain data, updated from [`CallEvent`]s and
//! the incoming-call events.

use std::collections::{HashMap, HashSet};

use diddy_core::{CallEvent, CallSessionView, CallStatus, IncomingCall, IncomingCallKind};

use crate::audio::{AppSound, AudioPlayer};

#[derive(Default)]
pub struct CallUiState {
    /// Matrix IDs of the people in each room's call (rooms without one are absent).
    room_calls: HashMap<String, Vec<String>>,
    /// Our call, including one that just ended with a message to show.
    pub session: Option<CallSessionView>,
    /// A join that failed, or another problem to tell the user about.
    pub error: Option<String>,
    /// A join request is in flight.
    pub joining: bool,
    /// Calls on offer, oldest first, at most one per room.
    incoming: Vec<IncomingCall>,
}

/// One-shot sounds a call change should play, in order.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CallSounds(Vec<AppSound>);

impl CallSounds {
    pub(crate) fn play(self, player: &AudioPlayer) {
        for sound in self.0 {
            player.play(sound);
        }
    }
}

impl CallUiState {
    pub(crate) fn apply(&mut self, event: CallEvent) -> CallSounds {
        let mut sounds = CallSounds::default();
        match event {
            CallEvent::RoomCall {
                room_id,
                participants,
            } => {
                if participants.is_empty() {
                    self.room_calls.remove(&room_id);
                } else {
                    self.room_calls.insert(room_id, participants);
                }
            }
            CallEvent::Session(session) => {
                let prev = live_session(self.session.as_ref());
                let next = live_session(session.as_ref());
                sounds = CallSounds(session_sounds(prev, next));
                if session.as_ref().is_some_and(|new| {
                    self.session
                        .as_ref()
                        .is_none_or(|old| old.room_id != new.room_id)
                }) {
                    self.error = None;
                }
                self.session = session;
                // Stops the ring without waiting for the core to say so.
                if let Some(room_id) = self.active_room().map(str::to_owned) {
                    self.end_incoming(&room_id);
                }
            }
        }
        sounds
    }

    /// People currently in `room_id`'s call.
    pub fn participants_in(&self, room_id: &str) -> &[String] {
        self.room_calls.get(room_id).map_or(&[], Vec::as_slice)
    }

    /// We are in (or connecting to) the call of `room_id`.
    pub fn in_call(&self, room_id: &str) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.room_id == room_id && !matches!(s.status, CallStatus::Ended(_)))
    }

    /// We are in any call.
    pub fn active_room(&self) -> Option<&str> {
        self.session
            .as_ref()
            .filter(|s| !matches!(s.status, CallStatus::Ended(_)))
            .map(|s| s.room_id.as_str())
    }

    /// Closes the "call ended" notice.
    pub fn dismiss(&mut self) {
        self.error = None;
        if self
            .session
            .as_ref()
            .is_some_and(|s| matches!(s.status, CallStatus::Ended(_)))
        {
            self.session = None;
        }
    }

    pub fn has_video(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.video.is_empty())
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

/// The line under the call panel's header while our call is running.
pub fn status_text(session: &CallSessionView) -> String {
    match &session.status {
        CallStatus::Connecting => "Connecting…".to_owned(),
        CallStatus::Ringing => "Calling…".to_owned(),
        CallStatus::Connected => {
            let n = session.participants.len();
            format!("In call · {n} participant{}", if n == 1 { "" } else { "s" })
        }
        CallStatus::Reconnecting => "Connection lost, reconnecting…".to_owned(),
        CallStatus::Ended(Some(reason)) => reason.clone(),
        CallStatus::Ended(None) => "The call ended.".to_owned(),
    }
}

/// The button that leaves the call. While a ring is out, leaving withdraws it,
/// so it reads "Cancel".
pub fn leave_label(status: &CallStatus) -> &'static str {
    match status {
        CallStatus::Ringing => "Cancel",
        _ => "Leave",
    }
}

/// What the banner says about an incoming call.
pub fn incoming_headline(call: &IncomingCall) -> String {
    match (call.kind, &call.room_name) {
        (IncomingCallKind::Ring, _) => format!("{} is calling you", call.caller_name),
        (IncomingCallKind::Notify, Some(room)) => {
            format!("{} started a call in {room}", call.caller_name)
        }
        (IncomingCallKind::Notify, None) => format!("{} started a call", call.caller_name),
    }
}

/// Title and body of the system notification, worded like message ones.
pub fn incoming_notification(call: &IncomingCall) -> (String, String) {
    let title = match &call.room_name {
        Some(room) => format!("{} — {room}", call.caller_name),
        None => call.caller_name.clone(),
    };
    let body = match call.kind {
        IncomingCallKind::Ring => "Incoming call",
        IncomingCallKind::Notify => "Started a call",
    };
    (title, body.to_owned())
}

fn live_session(session: Option<&CallSessionView>) -> Option<&CallSessionView> {
    session.filter(|s| matches!(s.status, CallStatus::Connected | CallStatus::Reconnecting))
}

fn session_sounds(
    previous: Option<&CallSessionView>,
    next: Option<&CallSessionView>,
) -> Vec<AppSound> {
    let (previous, next) = match (previous, next) {
        (None, None) => return Vec::new(),
        (None, Some(_)) => return vec![AppSound::CallJoin],
        (Some(_), None) => return vec![AppSound::CallLeave],
        (Some(a), Some(b)) if a.room_id != b.room_id => {
            return vec![AppSound::CallLeave, AppSound::CallJoin];
        }
        (Some(previous), Some(next)) => (previous, next),
    };

    let mut sounds = Vec::new();
    if previous.muted != next.muted {
        sounds.push(if next.muted {
            AppSound::Mute
        } else {
            AppSound::Unmute
        });
    }
    if previous.deafened != next.deafened {
        sounds.push(if next.deafened {
            AppSound::Deafen
        } else {
            AppSound::Undeafen
        });
    }

    let prev_members = remote_members(previous);
    let next_members = remote_members(next);
    if !prev_members.is_subset(&next_members) {
        sounds.push(AppSound::CallLeave);
    }
    if !next_members.is_subset(&prev_members) {
        sounds.push(AppSound::CallJoin);
    }
    sounds
}

fn remote_members(session: &CallSessionView) -> HashSet<&str> {
    session
        .participants
        .iter()
        .filter(|participant| !participant.is_local)
        .map(|participant| participant.member_id.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(room: &str, status: CallStatus) -> CallSessionView {
        CallSessionView {
            room_id: room.to_owned(),
            status,
            muted: false,
            deafened: false,
            camera_on: false,
            screen_sharing: false,
            encrypted: true,
            participants: Vec::new(),
            video: Vec::new(),
            notice: None,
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
    fn ended_calls_are_not_active_until_dismissed() {
        let mut state = CallUiState::default();
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connected,
        ))));
        assert!(state.in_call("!a:x") && state.active_room() == Some("!a:x"));
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Ended(Some("lost".into())),
        ))));
        assert!(!state.in_call("!a:x") && state.active_room().is_none());
        assert!(state.session.is_some(), "the notice stays visible");
        state.dismiss();
        assert!(state.session.is_none());
    }

    fn incoming(room: &str, kind: IncomingCallKind) -> IncomingCall {
        IncomingCall {
            room_id: room.to_owned(),
            kind,
            caller_id: "@alice:x".to_owned(),
            caller_name: "Alice".to_owned(),
            caller_avatar_url: None,
            room_name: (kind == IncomingCallKind::Notify).then(|| "Design".to_owned()),
            expires_at: std::time::SystemTime::UNIX_EPOCH,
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
        assert_eq!(incoming_headline(&ring), "Alice is calling you");
        assert_eq!(
            incoming_notification(&ring),
            ("Alice".into(), "Incoming call".into())
        );
        let group = incoming("!b:x", IncomingCallKind::Notify);
        assert_eq!(incoming_headline(&group), "Alice started a call in Design");
        assert_eq!(
            incoming_notification(&group),
            ("Alice — Design".into(), "Started a call".into())
        );
    }

    #[test]
    fn a_ringing_call_reads_calling_and_cancels() {
        let ringing = session("!a:x", CallStatus::Ringing);
        assert_eq!(status_text(&ringing), "Calling…");
        assert_eq!(leave_label(&ringing.status), "Cancel");
        assert_eq!(leave_label(&CallStatus::Connected), "Leave");
        let mut state = CallUiState::default();
        state.apply(CallEvent::Session(Some(ringing)));
        assert!(state.in_call("!a:x"), "a ring is a call we are in");
    }

    #[test]
    fn ended_calls_show_their_reason_or_a_plain_ending() {
        let mut call = session("!a:x", CallStatus::Ended(None));
        assert_eq!(status_text(&call), "The call ended.");
        call.status = CallStatus::Ended(Some("The call was declined.".into()));
        assert_eq!(status_text(&call), "The call was declined.");
    }

    #[test]
    fn a_new_session_clears_an_old_error() {
        let mut state = CallUiState {
            error: Some("failed".into()),
            ..Default::default()
        };
        state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connecting,
        ))));
        assert!(state.error.is_none());
    }

    #[test]
    fn toggle_sounds_follow_changes_in_call_state() {
        let mut state = CallUiState::default();
        let mut active = session("!a:x", CallStatus::Connected);
        state.apply(CallEvent::Session(Some(active.clone())));
        active.muted = true;
        active.deafened = true;
        let sounds = state.apply(CallEvent::Session(Some(active.clone())));
        assert_eq!(sounds, CallSounds(vec![AppSound::Mute, AppSound::Deafen]));
        assert!(state.apply(CallEvent::Session(Some(active))).0.is_empty());
        let left = state.apply(CallEvent::Session(None));
        assert_eq!(left, CallSounds(vec![AppSound::CallLeave]));
    }
}
