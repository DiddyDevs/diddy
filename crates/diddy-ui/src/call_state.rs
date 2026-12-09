//! What the UI knows about calls: which rooms have one running and our own
//! session. Plain data, updated from [`CallEvent`]s.

use std::collections::HashMap;

use diddy_core::{CallEvent, CallSessionView, CallStatus};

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
}

impl CallUiState {
    pub fn apply(&mut self, event: CallEvent) {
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
}
