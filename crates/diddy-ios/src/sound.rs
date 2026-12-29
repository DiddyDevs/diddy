//! Only opening the microphone may select the Bluetooth hands-free profile.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sound {
    #[default]
    Playback,
    Microphone,
}

impl Sound {
    /// Leave the capture thread's session alone until the call or recording ends.
    pub fn for_alerts(sound_in_use: bool) -> Option<Self> {
        (!sound_in_use).then_some(Self::Playback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_use_playback_at_launch_and_after_capture() {
        assert_eq!(Sound::default(), Sound::Playback);
        let capture = Sound::Microphone;
        assert_eq!(Sound::for_alerts(true).unwrap_or(capture), capture);
        assert_eq!(Sound::for_alerts(false), Some(Sound::Playback));
    }
}
