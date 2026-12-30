//! Only opening the microphone may select the Bluetooth hands-free profile.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sound {
    #[default]
    Playback,
    Call,
    Recording,
}

impl Sound {
    pub fn capture(recording: bool) -> Self {
        if recording {
            Self::Recording
        } else {
            Self::Call
        }
    }

    pub fn allows_haptics_during_recording(self) -> bool {
        self == Self::Call
    }

    /// Leave the capture thread's session alone until the call or recording ends.
    pub fn for_alerts(sound_in_use: bool) -> Option<Self> {
        (!sound_in_use).then_some(Self::Playback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_calls_allow_feedback_during_capture() {
        assert!(Sound::capture(false).allows_haptics_during_recording());
        assert!(!Sound::capture(true).allows_haptics_during_recording());
        assert!(!Sound::Playback.allows_haptics_during_recording());
    }

    #[test]
    fn alerts_use_playback_at_launch_and_after_capture() {
        assert_eq!(Sound::default(), Sound::Playback);
        let capture = Sound::Call;
        assert_eq!(Sound::for_alerts(true).unwrap_or(capture), capture);
        assert_eq!(Sound::for_alerts(false), Some(Sound::Playback));
    }
}
