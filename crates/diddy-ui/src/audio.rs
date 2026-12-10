//! Shared access to audio from GPUI views and event handlers.

use std::path::Path;

pub use diddy_audio::{AppSound, AudioConfig, AudioPlayer, Clip, ClipId, PcmClip, Soundboard};
use diddy_core::settings::Settings;
use gpui::Global;

/// Which sounds the settings let play. "Notification Sound" off silences the
/// sounds of arriving messages whatever their own switches say.
pub fn config_for(settings: &Settings) -> AudioConfig {
    let mut config = AudioConfig::default();
    for sound in AppSound::ALL {
        let message_sound = matches!(
            sound,
            AppSound::Message | AppSound::Mention | AppSound::Notification
        );
        let enabled =
            settings.sound_enabled(sound.id()) && (settings.notification_sounds || !message_sound);
        config.set_enabled(sound, enabled);
    }
    config
}

pub struct Audio {
    pub player: AudioPlayer,
    pub soundboard: Soundboard,
}

impl Audio {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            player: AudioPlayer::default(),
            soundboard: Soundboard::new(data_dir),
        }
    }
}

impl Global for Audio {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_follow_their_switches_and_the_notification_sound() {
        let mut settings = Settings::default();
        settings.set_sound_enabled(AppSound::CallRinging.id(), false);
        let config = config_for(&settings);
        assert!(config.is_enabled(AppSound::Message));
        assert!(!config.is_enabled(AppSound::CallRinging));
        assert!(!config.is_enabled(AppSound::Invitation));

        settings.notification_sounds = false;
        let config = config_for(&settings);
        assert!(!config.is_enabled(AppSound::Message));
        assert!(!config.is_enabled(AppSound::Mention));
        assert!(!config.is_enabled(AppSound::Notification));
        assert!(config.is_enabled(AppSound::CallJoin));
    }
}
