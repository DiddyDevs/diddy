//! What the UI knows about calls: which rooms have one running and our own
//! session. Plain data, updated from [`CallEvent`]s.

use std::collections::{HashMap, HashSet};

use diddy_core::{CallEvent, CallSessionView, CallStatus};

use crate::audio::{AppSound, AudioPlayer};

#[derive(Default)]
pub struct CallUiState {
    /// Matrix IDs of the people in each room's call (rooms without one are absent).
    room_calls: HashMap<String, Vec<String>>,
    ringing_rooms: HashSet<String>,
    /// Our call, including one that just ended with a message to show.
    pub session: Option<CallSessionView>,
    /// A join that failed, or another problem to tell the user about.
    pub error: Option<String>,
    /// A join request is in flight.
    pub joining: bool,
}

#[derive(Default)]
pub(crate) struct CallSounds {
    one_shots: Vec<AppSound>,
    ringing: Option<bool>,
}

impl CallSounds {
    pub(crate) fn play(self, player: &AudioPlayer) {
        for sound in self.one_shots {
            player.play(sound);
        }
        match self.ringing {
            Some(true) => player.play(AppSound::CallRinging),
            Some(false) => player.stop(AppSound::CallRinging),
            None => {}
        }
    }
}

impl CallUiState {
    pub(crate) fn apply(&mut self, event: CallEvent) -> CallSounds {
        let was_ringing = self.is_ringing();
        let mut sounds = CallSounds::default();
        match event {
            CallEvent::RoomCall {
                room_id,
                participants,
                incoming_dm,
            } => {
                if !incoming_dm {
                    self.ringing_rooms.remove(&room_id);
                } else if !self.room_calls.contains_key(&room_id)
                    && !live_session(self.session.as_ref()).is_some_and(|s| s.room_id == room_id)
                {
                    self.ringing_rooms.insert(room_id.clone());
                }
                if participants.is_empty() {
                    self.room_calls.remove(&room_id);
                } else {
                    self.room_calls.insert(room_id, participants);
                }
            }
            CallEvent::Session(session) => {
                let prev = live_session(self.session.as_ref());
                let next = live_session(session.as_ref());
                sounds.one_shots = session_sounds(prev, next);
                if let Some(joined) = next {
                    self.ringing_rooms.remove(&joined.room_id);
                }
                if session.as_ref().is_some_and(|new| {
                    self.session
                        .as_ref()
                        .is_none_or(|old| old.room_id != new.room_id)
                }) {
                    self.error = None;
                }
                self.session = session;
            }
        }
        let is_ringing = self.is_ringing();
        sounds.ringing = (was_ringing != is_ringing).then_some(is_ringing);
        sounds
    }

    pub(crate) fn is_ringing(&self) -> bool {
        !self.ringing_rooms.is_empty()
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
            incoming_dm: false,
        });
        assert_eq!(state.participants_in("!a:x"), ["@u:x"]);
        state.apply(CallEvent::RoomCall {
            room_id: "!a:x".into(),
            participants: Vec::new(),
            incoming_dm: false,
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
    fn ringing_stops_when_each_incoming_call_is_joined_or_ends() {
        let mut state = CallUiState::default();
        for (room_id, ringing) in [("!a:x", Some(true)), ("!b:x", None)] {
            let sounds = state.apply(CallEvent::RoomCall {
                room_id: room_id.into(),
                participants: vec!["@u:x".into()],
                incoming_dm: true,
            });
            assert_eq!(sounds.ringing, ringing);
        }
        let joined = state.apply(CallEvent::Session(Some(session(
            "!a:x",
            CallStatus::Connected,
        ))));
        assert_eq!(joined.one_shots, [AppSound::CallJoin]);
        assert!(state.is_ringing());
        let ended = state.apply(CallEvent::RoomCall {
            room_id: "!b:x".into(),
            participants: Vec::new(),
            incoming_dm: false,
        });
        assert_eq!(ended.ringing, Some(false));
    }

    #[test]
    fn toggle_sounds_follow_changes_in_call_state() {
        let mut state = CallUiState::default();
        let mut active = session("!a:x", CallStatus::Connected);
        state.apply(CallEvent::Session(Some(active.clone())));
        active.muted = true;
        active.deafened = true;
        let sounds = state.apply(CallEvent::Session(Some(active.clone())));
        assert_eq!(sounds.one_shots, [AppSound::Mute, AppSound::Deafen]);
        assert!(
            state
                .apply(CallEvent::Session(Some(active)))
                .one_shots
                .is_empty()
        );
        let left = state.apply(CallEvent::Session(None));
        assert_eq!(left.one_shots, [AppSound::CallLeave]);
    }
}
