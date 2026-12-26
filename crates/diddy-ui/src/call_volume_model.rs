//! The words for how loud somebody plays for us ([`diddy_core::call_volumes`]).

pub use diddy_core::call_volumes::{MemberVolume, Sound};

pub fn title(sound: Sound) -> &'static str {
    match sound {
        Sound::Voice => diddy_i18n::t!("Volume"),
        Sound::Stream => diddy_i18n::t!("Stream Volume"),
    }
}

/// What the menu shows beside "Volume": "Muted" or the percentage.
pub fn label(volume: MemberVolume) -> String {
    if volume.is_silent() {
        diddy_i18n::t!("Muted").to_owned()
    } else {
        format!("{}%", (volume.effective() * 100.).round() as u32)
    }
}

/// The tooltip and name of the mute button.
pub fn mute_button_label(volume: MemberVolume, sound: Sound) -> &'static str {
    match (sound, volume.is_silent()) {
        (Sound::Voice, true) => diddy_i18n::t!("Unmute for me"),
        (Sound::Voice, false) => diddy_i18n::t!("Mute for me"),
        (Sound::Stream, true) => diddy_i18n::t!("Unmute stream for me"),
        (Sound::Stream, false) => diddy_i18n::t!("Mute stream for me"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_member_plays_at_full_volume() {
        let volume = MemberVolume::default();
        assert_eq!(label(volume), "100%");
        assert_eq!(mute_button_label(volume, Sound::Voice), "Mute for me");
    }

    #[test]
    fn a_silent_person_is_muted_whatever_the_slider_says() {
        let muted = MemberVolume::default().with_level(0.42).toggled();
        assert_eq!(label(muted), "Muted");
        assert_eq!(mute_button_label(muted, Sound::Voice), "Unmute for me");
        assert_eq!(label(muted.toggled()), "42%");
        assert_eq!(label(MemberVolume::default().with_level(0.)), "Muted");
    }
}
