//! App sounds, local soundboard playback and voice message recording,
//! independent of the UI and Matrix.

mod decode;
mod playback;
mod recorder;
mod soundboard;
mod synthesis;
mod voice_encode;

use std::collections::HashSet;

pub use decode::PcmClip;
pub use playback::AudioPlayer;
pub use recorder::{VoiceRecorder, VoiceRecording};
pub use soundboard::{Clip, ClipId, Soundboard};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AppSound {
    Message,
    Mention,
    Notification,
    /// Repeats until stopped with [`AudioPlayer::stop`].
    CallRinging,
    CallJoin,
    CallLeave,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

/// Shared playback volume and individual app sound preferences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioConfig {
    /// Master volume as a percentage. Playback clamps values above 100.
    pub volume: u8,
    pub disabled_sounds: HashSet<AppSound>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            volume: 100,
            disabled_sounds: HashSet::new(),
        }
    }
}

impl AudioConfig {
    pub fn set_enabled(&mut self, sound: AppSound, enabled: bool) {
        if enabled {
            self.disabled_sounds.remove(&sound);
        } else {
            self.disabled_sounds.insert(sound);
        }
    }

    pub fn is_enabled(&self, sound: AppSound) -> bool {
        !self.disabled_sounds.contains(&sound)
    }
}
