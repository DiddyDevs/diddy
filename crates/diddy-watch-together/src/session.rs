//! The shared video of the call you are in, as the UI sees it: the last shared state, and the
//! session you closed for yourself (it keeps running for the others). The engine updates this state
//! and the plugin sends the resulting messages.

use crate::protocol::{
    CallDevice, Playback, SharedPatch, SharedWatch, StateMessage, expected_position, from_message,
    is_newer, next_change, rebase, start_watch,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WatchSession {
    shared: Option<SharedWatch>,
    closed: Option<String>,
}

impl WatchSession {
    pub fn shared(&self) -> Option<&SharedWatch> {
        self.shared.as_ref()
    }

    /// The session you closed for yourself.
    pub fn closed_session(&self) -> Option<&str> {
        self.closed.as_deref()
    }

    /// The state the player should show: running and not closed for you.
    pub fn visible(&self) -> Option<&SharedWatch> {
        self.shared
            .as_ref()
            .filter(|s| s.is_running() && self.closed.as_deref() != Some(s.session.as_str()))
    }

    /// A state from another call member; returns true when it replaced ours.
    pub fn receive(&mut self, shared: SharedWatch) -> bool {
        if !is_newer(&shared, self.shared.as_ref()) {
            return false;
        }
        self.shared = Some(shared);
        true
    }

    /// The same for a message that has just arrived.
    pub fn receive_message(&mut self, message: StateMessage, sender: &str, now: u64) -> bool {
        self.receive(from_message(message, sender, now))
    }

    /// Starts a new video for everybody; the result is to be sent.
    pub fn start(
        &mut self,
        video_id: &str,
        start: f64,
        author: &CallDevice,
        now: u64,
        pick: impl FnMut(usize) -> usize,
    ) -> SharedWatch {
        let shared = start_watch(video_id, start, self.shared.as_ref(), author, now, pick);
        self.shared = Some(shared.clone());
        self.closed = None;
        shared
    }

    /// A change you made in the player (play, pause, seek, speed, skip); the result is to be
    /// sent. Nothing is shared while nothing runs.
    pub fn change(
        &mut self,
        patch: SharedPatch,
        author: &CallDevice,
        now: u64,
    ) -> Option<SharedWatch> {
        let current = self.shared.as_ref().filter(|s| s.is_running())?;
        let next = next_change(current, patch, author, now);
        self.shared = Some(next.clone());
        Some(next)
    }

    pub fn stop_for_everyone(&mut self, author: &CallDevice, now: u64) -> Option<SharedWatch> {
        self.change(SharedPatch::state(Playback::Stopped), author, now)
    }

    pub fn close_for_me(&mut self) {
        if let Some(shared) = &self.shared {
            self.closed = Some(shared.session.clone());
        }
    }

    pub fn reopen(&mut self) {
        self.closed = None;
    }

    /// The answer to a late joiner: the current state, restated at `now`.
    pub fn answer_request(&self, now: u64) -> Option<SharedWatch> {
        self.shared.as_ref().map(|s| rebase(s, now))
    }

    /// Where the video should be now, if one is visible.
    pub fn position(&self, now: u64) -> Option<f64> {
        self.visible().map(|s| expected_position(s, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> CallDevice {
        CallDevice {
            user_id: "@me:x".into(),
            device_id: "ME".into(),
        }
    }

    fn started(now: u64) -> (WatchSession, SharedWatch) {
        let mut session = WatchSession::default();
        let shared = session.start("dQw4w9WgXcQ", 10.0, &me(), now, |_| 3);
        (session, shared)
    }

    #[test]
    fn starting_shows_the_video_and_reopens_a_closed_one() {
        let (mut session, shared) = started(1000);
        assert_eq!(session.visible(), Some(&shared));
        session.close_for_me();
        assert!(session.visible().is_none());
        assert_eq!(session.closed_session(), Some(shared.session.as_str()));
        session.start("dQw4w9WgXcQ", 0.0, &me(), 2000, |_| 4);
        assert!(session.visible().is_some());
        assert_eq!(session.closed_session(), None);
    }

    #[test]
    fn closing_for_me_keeps_the_session_running_for_the_others() {
        let (mut session, shared) = started(1000);
        session.close_for_me();
        assert_eq!(session.shared(), Some(&shared));
        session.reopen();
        assert_eq!(session.visible(), Some(&shared));
        // a closed session stays closed when a change of it arrives
        session.close_for_me();
        let mut change = shared.clone();
        change.seq += 1;
        change.author.user_id = "@other:x".into();
        assert!(session.receive(change));
        assert!(session.visible().is_none());
        // a new session of somebody else shows up
        let mut other = shared;
        other.session = "ZZZZZZZZ00000000".into();
        other.seq += 5;
        assert!(session.receive(other));
        assert!(session.visible().is_some());
    }

    #[test]
    fn only_newer_states_are_taken() {
        let (mut session, shared) = started(1000);
        assert!(!session.receive(shared.clone()));
        let mut old = shared.clone();
        old.seq = 0;
        assert!(!session.receive(old));
        let mut newer = shared;
        newer.seq = 9;
        newer.position = 77.0;
        assert!(session.receive(newer));
        assert_eq!(session.shared().unwrap().position, 77.0);
    }

    #[test]
    fn changes_are_numbered_and_stopping_ends_the_video() {
        let (mut session, shared) = started(1000);
        let paused = session
            .change(SharedPatch::state(Playback::Paused), &me(), 3000)
            .unwrap();
        assert_eq!((paused.seq, paused.position), (shared.seq + 1, 12.0));
        let stopped = session.stop_for_everyone(&me(), 4000).unwrap();
        assert_eq!(stopped.state, Playback::Stopped);
        assert!(session.visible().is_none());
        // nothing to change or stop any more
        assert!(
            session
                .change(SharedPatch::rate(2.0), &me(), 5000)
                .is_none()
        );
        assert!(session.stop_for_everyone(&me(), 5000).is_none());
        // the next video continues the numbering, so the others take it
        let next = session.start("dQw4w9WgXcQ", 0.0, &me(), 6000, |_| 1);
        assert_eq!(next.seq, stopped.seq + 1);
    }

    #[test]
    fn nothing_changes_without_a_video() {
        let mut session = WatchSession::default();
        assert!(session.change(SharedPatch::rate(2.0), &me(), 1).is_none());
        assert!(session.answer_request(1).is_none());
        session.close_for_me();
        assert_eq!(session.closed_session(), None);
        assert_eq!(session.position(1), None);
    }

    #[test]
    fn a_late_joiner_gets_the_state_rebased_to_now() {
        let (session, _) = started(1000);
        let answer = session.answer_request(6000).unwrap();
        assert_eq!((answer.position, answer.ts), (15.0, 6000));
        assert_eq!(session.position(6000), Some(15.0));
    }

    #[test]
    fn receiving_a_message_applies_the_clock_rule() {
        let mut session = WatchSession::default();
        let message = StateMessage {
            room: "!r:x".into(),
            session: "AbCdEfGh12345678".into(),
            video_id: "dQw4w9WgXcQ".into(),
            state: Playback::Playing,
            position: 5.0,
            rate: 1.0,
            ts: 1,
            seq: 2,
            author: None,
        };
        assert!(session.receive_message(message, "@a:x", 10_000_000));
        assert_eq!(session.shared().unwrap().ts, 10_000_000);
        assert_eq!(session.shared().unwrap().author.user_id, "@a:x");
    }
}
