//! The position of a video without sound: wall-clock time since play,
//! stopped while paused. A video with sound follows its audio instead.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackClock {
    /// Position when the clock last started or stopped.
    base: Duration,
    /// When it started running, `None` while paused.
    since: Option<Instant>,
}

impl PlaybackClock {
    /// A paused clock at `position`.
    pub fn paused_at(position: Duration) -> Self {
        Self {
            base: position,
            since: None,
        }
    }

    pub fn position(&self, now: Instant) -> Duration {
        match self.since {
            Some(since) => self.base + now.saturating_duration_since(since),
            None => self.base,
        }
    }

    pub fn paused(&self) -> bool {
        self.since.is_none()
    }

    pub fn resume(&mut self, now: Instant) {
        if self.since.is_none() {
            self.since = Some(now);
        }
    }

    pub fn pause(&mut self, now: Instant) {
        self.base = self.position(now);
        self.since = None;
    }

    /// Jumps to `position`, running on if it ran.
    pub fn seek(&mut self, position: Duration, now: Instant) {
        self.base = position;
        if self.since.is_some() {
            self.since = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_only_while_playing() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = PlaybackClock::paused_at(Duration::from_secs(1));
        assert!(clock.paused());
        assert_eq!(clock.position(at(500)), Duration::from_secs(1));
        clock.resume(at(500));
        clock.resume(at(700));
        assert_eq!(clock.position(at(1500)), Duration::from_secs(2));
        clock.pause(at(1500));
        assert_eq!(clock.position(at(9000)), Duration::from_secs(2));
        clock.seek(Duration::from_secs(10), at(9000));
        assert!(clock.paused());
        clock.resume(at(9000));
        clock.seek(Duration::from_secs(5), at(9100));
        assert_eq!(clock.position(at(9600)), Duration::from_millis(5500));
    }
}
