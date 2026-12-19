//! How loud a person in a call plays for us (#88), as the previous client's
//! call menu sets it: a slider from 0 to 100 % and a "Mute for me" button
//! that remembers the level, so unmuting brings it back. A screen share's
//! sound has a volume of its own, set from the stream's tile.

/// Which sound of a call member a volume is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    /// Their microphone.
    Voice,
    /// The sound of their screen share.
    Stream,
}

impl Sound {
    /// The heading above the slider, in the previous client's words.
    pub fn title(self) -> &'static str {
        match self {
            Self::Voice => "Volume",
            Self::Stream => "Stream Volume",
        }
    }

    /// What `set_call_participant_volume` calls `screen_share`.
    pub fn is_stream(self) -> bool {
        self == Self::Stream
    }
}

/// The volume of one call member, for us only. Nothing is sent to anyone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemberVolume {
    /// The slider's level, 0 to 1.
    pub level: f32,
    /// "Mute for me": silent, while the slider keeps its level.
    pub muted: bool,
}

impl Default for MemberVolume {
    fn default() -> Self {
        Self {
            level: 1.,
            muted: false,
        }
    }
}

impl MemberVolume {
    /// What playback uses, 0 to 1.
    pub fn effective(self) -> f32 {
        if self.muted || !self.level.is_finite() {
            0.
        } else {
            self.level.clamp(0., 1.)
        }
    }

    /// Silent, by the mute button or by the slider at 0.
    pub fn is_silent(self) -> bool {
        self.effective() == 0.
    }

    /// A click or drag on the slider at `fraction` (0 to 1) sets the level and
    /// ends a mute, as moving the old client's slider did.
    pub fn with_level(self, fraction: f32) -> Self {
        let level = if fraction.is_finite() {
            fraction.clamp(0., 1.)
        } else {
            self.level
        };
        Self {
            level,
            muted: false,
        }
    }

    /// The mute button: silences a person who plays, and brings back the
    /// last level for one who is silent. A slider pulled down to 0 comes
    /// back at full volume, since 0 would still be silent.
    pub fn toggled(self) -> Self {
        if self.is_silent() {
            Self {
                level: if self.level > 0. { self.level } else { 1. },
                muted: false,
            }
        } else {
            Self {
                level: self.level,
                muted: true,
            }
        }
    }

    /// What the menu shows beside "Volume": "Muted" or the percentage.
    pub fn label(self) -> String {
        if self.is_silent() {
            "Muted".to_owned()
        } else {
            format!("{}%", (self.effective() * 100.).round() as u32)
        }
    }

    /// The tooltip and name of the mute button.
    pub fn mute_button_label(self, sound: Sound) -> &'static str {
        match (sound, self.is_silent()) {
            (Sound::Voice, true) => "Unmute for me",
            (Sound::Voice, false) => "Mute for me",
            (Sound::Stream, true) => "Unmute stream for me",
            (Sound::Stream, false) => "Mute stream for me",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_member_plays_at_full_volume() {
        let volume = MemberVolume::default();
        assert_eq!(volume.effective(), 1.);
        assert_eq!(volume.label(), "100%");
        assert_eq!(volume.mute_button_label(Sound::Voice), "Mute for me");
    }

    #[test]
    fn muting_keeps_the_level_for_unmuting() {
        let muted = MemberVolume::default().with_level(0.42).toggled();
        assert_eq!(muted.effective(), 0.);
        assert_eq!(muted.label(), "Muted");
        assert_eq!(muted.mute_button_label(Sound::Voice), "Unmute for me");
        let back = muted.toggled();
        assert_eq!(back.effective(), 0.42);
        assert_eq!(back.label(), "42%");
    }

    #[test]
    fn moving_the_slider_ends_a_mute() {
        let volume = MemberVolume::default().toggled().with_level(0.7);
        assert!(!volume.muted);
        assert_eq!(volume.label(), "70%");
    }

    #[test]
    fn a_slider_at_zero_is_muted_and_unmutes_to_full() {
        let volume = MemberVolume::default().with_level(0.);
        assert!(volume.is_silent());
        assert_eq!(volume.label(), "Muted");
        assert_eq!(volume.toggled().effective(), 1.);
    }

    #[test]
    fn levels_are_clamped() {
        assert_eq!(MemberVolume::default().with_level(1.5).effective(), 1.);
        assert_eq!(MemberVolume::default().with_level(-1.).effective(), 0.);
        let kept = MemberVolume::default().with_level(0.3).with_level(f32::NAN);
        assert_eq!(kept.effective(), 0.3);
    }

    #[test]
    fn a_stream_has_its_own_wording() {
        assert_eq!(Sound::Voice.title(), "Volume");
        assert_eq!(Sound::Stream.title(), "Stream Volume");
        assert!(Sound::Stream.is_stream() && !Sound::Voice.is_stream());
        let volume = MemberVolume::default();
        assert_eq!(
            volume.mute_button_label(Sound::Stream),
            "Mute stream for me"
        );
        assert_eq!(
            volume.toggled().mute_button_label(Sound::Stream),
            "Unmute stream for me"
        );
    }
}
