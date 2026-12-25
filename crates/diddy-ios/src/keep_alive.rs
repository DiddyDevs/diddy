//! Staying connected while another app is in front.
//!
//! An app signed with a free Apple ID gets no pushes, and iOS stops an app in the background within
//! half a minute, unless it plays sound. So Diddy plays silence, beside the sound of other apps.
//! This says when: only in the background, only if the user wants it, and never while the
//! microphone or a call has the sound. The silence can stop at any time without a word (a phone
//! call, headphones, a call that lets go of the sound), so it is looked at again and again.
//! [`crate::background`] does what this orders.

/// Seconds until a start that failed is tried again, the last one from then on.
const RETRIES: [u32; 5] = [1, 2, 5, 10, 30];
/// Seconds until the silence is looked at again after it started, the last one from then on.
const CHECKS: [u32; 4] = [1, 2, 5, 60];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The user wants to stay connected, and there is something to stay connected to.
    Wanted(bool),
    Background(bool),
    /// A call or a recording needs the sound for itself; it keeps the app running as well.
    InUse(bool),
    /// What became of [`Order::Play`].
    Started(bool),
    /// iOS changed something about the sound; the silence may have stopped.
    Changed,
    /// A phone call or an alarm took the sound.
    Interrupted,
    Timer(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Start the silence afresh and answer with [`Event::Started`].
    Play,
    /// Stop it. With `release` nobody else in the app needs the sound now.
    Stop { release: bool },
    /// Send [`Event::Timer`] with this number.
    Wait { seconds: u32, timer: u32 },
}

#[derive(Clone, Debug, Default)]
pub struct KeepAlive {
    wanted: bool,
    background: bool,
    in_use: bool,
    /// Told to play and not to stop since.
    on: bool,
    failures: usize,
    checks: usize,
    /// The timer that counts; older ones are ignored.
    timer: u32,
}

impl KeepAlive {
    fn due(&self) -> bool {
        self.wanted && self.background && !self.in_use
    }

    /// `playing` is whether the silence plays right now, as iOS says.
    pub fn on(&mut self, event: Event, playing: bool) -> Option<Order> {
        match event {
            Event::Wanted(wanted) => self.wanted = wanted,
            Event::Background(background) => self.background = background,
            Event::InUse(in_use) => self.in_use = in_use,
            Event::Timer(timer) if timer != self.timer => return None,
            Event::Started(_) | Event::Changed | Event::Interrupted | Event::Timer(_) => {}
        }
        if !self.due() {
            // Also a timer that still runs has nothing to do any more.
            self.timer += 1;
            return std::mem::take(&mut self.on).then_some(Order::Stop {
                release: !self.in_use,
            });
        }
        match event {
            Event::Started(true) => {
                self.failures = 0;
                self.checks = 0;
                Some(self.wait(CHECKS[0]))
            }
            Event::Started(false) => {
                let pause = RETRIES[self.failures.min(RETRIES.len() - 1)];
                self.failures += 1;
                Some(self.wait(pause))
            }
            // It cannot start now, and iOS does not always say when it can.
            Event::Interrupted => Some(self.wait(RETRIES[2])),
            _ if !playing => {
                // While a retry is under way only its timer or another change starts it.
                let waits = self.on
                    && matches!(
                        event,
                        Event::Wanted(_) | Event::Background(_) | Event::InUse(_)
                    );
                if waits {
                    return None;
                }
                self.on = true;
                Some(Order::Play)
            }
            Event::Timer(_) => {
                self.checks = (self.checks + 1).min(CHECKS.len() - 1);
                Some(self.wait(CHECKS[self.checks]))
            }
            _ => None,
        }
    }

    fn wait(&mut self, seconds: u32) -> Order {
        self.timer += 1;
        Order::Wait {
            seconds,
            timer: self.timer,
        }
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn in_background() -> KeepAlive {
        let mut silence = KeepAlive::default();
        assert_eq!(silence.on(Event::Wanted(true), false), None);
        assert_eq!(
            silence.on(Event::Background(true), false),
            Some(Order::Play)
        );
        silence
    }

    fn wait(silence: &mut KeepAlive, event: Event, playing: bool) -> (u32, u32) {
        match silence.on(event, playing) {
            Some(Order::Wait { seconds, timer }) => (seconds, timer),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_failed_start_is_tried_again_ever_more_slowly() {
        let mut silence = in_background();
        let mut pauses = Vec::new();
        for _ in 0..7 {
            let (seconds, timer) = wait(&mut silence, Event::Started(false), false);
            pauses.push(seconds);
            assert_eq!(silence.on(Event::Timer(timer), false), Some(Order::Play));
        }
        assert_eq!(pauses, [1, 2, 5, 10, 30, 30, 30]);
        assert_eq!(wait(&mut silence, Event::Started(true), true).0, 1);
        assert_eq!(wait(&mut silence, Event::Started(false), false).0, 1);
    }

    #[test]
    fn the_silence_is_looked_at_again_and_again() {
        let mut silence = in_background();
        let (mut seconds, mut timer) = wait(&mut silence, Event::Started(true), true);
        let mut pauses = vec![seconds];
        for _ in 0..5 {
            (seconds, timer) = wait(&mut silence, Event::Timer(timer), true);
            pauses.push(seconds);
        }
        assert_eq!(pauses, [1, 2, 5, 60, 60, 60]);
        assert_eq!(silence.on(Event::Timer(timer), false), Some(Order::Play));
    }

    #[test]
    fn a_call_gets_the_sound_and_the_foreground_lets_go_of_it() {
        let mut silence = in_background();
        silence.on(Event::Started(true), true);
        assert_eq!(
            silence.on(Event::InUse(true), true),
            Some(Order::Stop { release: false })
        );
        assert_eq!(silence.on(Event::Changed, false), None);
        assert_eq!(silence.on(Event::InUse(false), false), Some(Order::Play));
        assert_eq!(
            silence.on(Event::Background(false), true),
            Some(Order::Stop { release: true })
        );
        assert_eq!(silence.on(Event::Background(false), false), None);
    }

    #[test]
    fn a_phone_call_is_waited_for() {
        let mut silence = in_background();
        silence.on(Event::Started(true), true);
        assert_eq!(wait(&mut silence, Event::Interrupted, false).0, 5);
        assert_eq!(silence.on(Event::Changed, false), Some(Order::Play));
    }

    #[test]
    fn nothing_plays_for_who_does_not_want_it() {
        let mut silence = KeepAlive::default();
        assert_eq!(silence.on(Event::Background(true), false), None);
        assert_eq!(silence.on(Event::Wanted(true), false), Some(Order::Play));
        assert_eq!(
            silence.on(Event::Wanted(false), true),
            Some(Order::Stop { release: true })
        );
    }
}
