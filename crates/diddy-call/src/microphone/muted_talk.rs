//! The reminder for talking into a muted microphone. [`MutedTalk`] listens in the microphone's
//! task and [`Reminder`] decides in the call's actor what is shown. What they tell each other is
//! under way for a while, so the actor numbers every use of the switches.

use std::time::{Duration, Instant};

use crate::model::LocalFlags;
use crate::view::CallAudio;

#[cfg(test)]
mod spec;

/// How long the reminder stays.
const SHOWN_FOR: Duration = Duration::from_secs(6);
/// Frames of 10 ms after muting that do not count: the end of a sentence.
const GRACE: u16 = 200;
/// Frames without another reminder after one.
const REST: u16 = 6000;
/// Frames of speech, less those without, that call for one.
const ENOUGH: u8 = 80;

/// The microphone's side: one [`MutedTalk::frame`] for each muted frame.
#[derive(Clone, Debug)]
pub(super) struct MutedTalk {
    /// The number of the switches as the microphone knows them.
    switches: u64,
    rest: u16,
    listen: u8,
    score: u8,
}

impl Default for MutedTalk {
    fn default() -> Self {
        Self {
            switches: 0,
            rest: GRACE,
            listen: 0,
            score: 0,
        }
    }
}

impl MutedTalk {
    /// A switch was used. Muting or unmuting starts over.
    pub(super) fn switched(&mut self, switches: u64, mute_changed: bool) {
        if mute_changed {
            *self = Self::default();
        }
        self.switches = switches;
    }

    /// One muted frame. Gives the number of the switches once there was enough speech.
    ///
    /// Nobody `listens` while deafened or while the speakers would count as our voice. Rests
    /// pass in that time too, but what was heard before it does not last.
    pub(super) fn frame(
        &mut self,
        listens: bool,
        rms: f32,
        speech: impl FnOnce() -> f32,
    ) -> Option<u64> {
        if self.rest > 0 {
            self.rest -= 1;
            return None;
        }
        if !listens {
            self.forget();
            return None;
        }
        let loud = rms >= 500.0;
        let judged = loud || self.listen > 0;
        if loud {
            self.listen = 50;
        } else {
            self.listen = self.listen.saturating_sub(1);
        }
        if judged && speech() >= 0.85 {
            self.score += 1;
        } else {
            self.score = self.score.saturating_sub(1);
        }
        if self.score < ENOUGH {
            return None;
        }
        // No rest yet: alone or reconnecting there is no reminder, and the next words count.
        self.forget();
        Some(self.switches)
    }

    /// The reminder is up.
    pub(super) fn reminded(&mut self) {
        self.forget();
        self.rest = REST;
    }

    fn forget(&mut self) {
        self.listen = 0;
        self.score = 0;
    }
}

/// The actor's side: whether the reminder is up.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reminder {
    /// Counts the uses of the switches.
    switches: u64,
    until: Option<Instant>,
}

impl Reminder {
    /// A switch was used. Gives its number for the microphone: speech heard before is stale.
    pub(crate) fn switched(&mut self, local: &LocalFlags, agent: CallAudio) -> u64 {
        if !own_mute(local, agent) {
            self.until = None;
        }
        self.switches += 1;
        self.switches
    }

    /// The microphone heard speech when the switches had the number `heard`. True if the
    /// reminder goes up for it. It is no `use` while we are alone or not connected, and without
    /// echo cancellation.
    pub(crate) fn heard(
        &mut self,
        heard: u64,
        local: &LocalFlags,
        agent: CallAudio,
        usable: bool,
        now: Instant,
    ) -> bool {
        let goes_up = heard == self.switches && usable && own_mute(local, agent);
        if goes_up {
            self.until = Some(now + SHOWN_FOR);
        }
        goes_up
    }

    /// When the reminder goes, while it is up.
    pub(crate) fn until(&self) -> Option<Instant> {
        self.until
    }

    /// Its time is up.
    pub(crate) fn expire(&mut self) {
        self.until = None;
    }

    pub(crate) fn shown(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| until > now)
    }
}

/// Muted by our own choice, so that there is something to tell.
fn own_mute(local: &LocalFlags, agent: CallAudio) -> bool {
    local.muted && !local.deafened && !agent.muted && !agent.deafened
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many of `frames` of speech it takes, if they are enough.
    fn speak(talk: &mut MutedTalk, listens: bool, frames: u16) -> Option<u16> {
        (1..=frames).find(|_| talk.frame(listens, 500.0, || 0.85).is_some())
    }

    fn quiet(talk: &mut MutedTalk, listens: bool, frames: u16) {
        for _ in 0..frames {
            assert_eq!(talk.frame(listens, 0.0, || 0.0), None);
        }
    }

    #[test]
    fn speech_after_muting_and_again_after_a_minute() {
        let mut talk = MutedTalk::default();
        assert_eq!(speak(&mut talk, true, 1000), Some(GRACE + 80));
        talk.reminded();
        assert_eq!(speak(&mut talk, true, 10_000), Some(REST + 80));
    }

    #[test]
    fn without_a_reminder_there_is_no_rest() {
        let mut talk = MutedTalk::default();
        assert_eq!(speak(&mut talk, true, 1000), Some(GRACE + 80));
        assert_eq!(speak(&mut talk, true, 1000), Some(80));
    }

    #[test]
    fn the_minute_passes_while_nobody_listens() {
        let mut talk = MutedTalk::default();
        talk.reminded();
        quiet(&mut talk, false, REST);
        assert_eq!(speak(&mut talk, true, 1000), Some(80));
    }

    #[test]
    fn what_was_heard_before_nobody_listened_is_forgotten() {
        let mut talk = MutedTalk::default();
        assert_eq!(speak(&mut talk, true, GRACE + 79), None);
        quiet(&mut talk, false, 1);
        assert_eq!(speak(&mut talk, true, 1000), Some(80));
    }

    #[test]
    fn only_muting_and_unmuting_start_over() {
        let mut talk = MutedTalk::default();
        assert_eq!(speak(&mut talk, true, GRACE + 79), None);
        talk.switched(1, false);
        assert_eq!(talk.frame(true, 500.0, || 0.85), Some(1));
        talk.switched(2, true);
        assert_eq!(speak(&mut talk, true, 1000), Some(GRACE + 80));
    }

    #[test]
    fn silence_noise_and_short_words_do_not_trigger() {
        let mut talk = MutedTalk::default();
        for _ in 0..500 {
            assert_eq!(talk.frame(true, 0.0, || panic!("quiet")), None);
        }
        for _ in 0..300 {
            assert_eq!(talk.frame(true, 2000.0, || 0.84), None);
        }
        for _ in 0..3 {
            for _ in 0..50 {
                assert_eq!(talk.frame(true, 600.0, || 1.0), None);
            }
            for _ in 0..50 {
                assert_eq!(talk.frame(true, 499.0, || 0.0), None);
            }
            assert_eq!(talk.frame(true, 499.0, || panic!("quiet again")), None);
        }
    }

    #[test]
    fn stale_or_useless_speech_raises_nothing() {
        let now = Instant::now();
        let muted = LocalFlags {
            muted: true,
            deafened: false,
        };
        let free = CallAudio::default();
        let mut reminder = Reminder::default();
        let first = reminder.switched(&muted, free);
        // Unmuted and muted again while the notice was under way.
        reminder.switched(&LocalFlags::default(), free);
        let second = reminder.switched(&muted, free);
        assert!(!reminder.heard(first, &muted, free, true, now));
        assert!(!reminder.heard(second, &muted, free, false, now));
        let agent = CallAudio {
            muted: true,
            deafened: false,
        };
        assert!(!reminder.heard(second, &muted, agent, true, now));
        assert!(reminder.heard(second, &muted, free, true, now));
        assert!(reminder.shown(now));
        assert!(!reminder.shown(now + SHOWN_FOR));
        reminder.switched(&muted, agent);
        assert!(!reminder.shown(now));
    }
}
