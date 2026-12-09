//! App sounds and local soundboard playback, independent of the UI and Matrix.

mod decode;
#[cfg(feature = "playback")]
mod playback;
mod soundboard;
#[cfg(feature = "playback")]
mod synthesis;

use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, Serialize};

pub use decode::PcmClip;
#[cfg(feature = "playback")]
pub use playback::AudioPlayer;
pub use soundboard::{Clip, ClipId, Soundboard};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppSound {
    Message,
    Mention,
    Notification,
    /// Repeats until explicitly stopped.
    CallRinging,
    CallJoin,
    CallLeave,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

impl AppSound {
    pub const ALL: [Self; 10] = [
        Self::Message,
        Self::Mention,
        Self::Notification,
        Self::CallRinging,
        Self::CallJoin,
        Self::CallLeave,
        Self::Mute,
        Self::Unmute,
        Self::Deafen,
        Self::Undeafen,
    ];
}

/// Shared playback volume and individual app sound preferences.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Master volume as a percentage. Playback clamps values above 100.
    #[serde(deserialize_with = "deserialize_volume")]
    pub volume: u8,
    #[serde(deserialize_with = "deserialize_disabled_sounds")]
    pub disabled_sounds: BTreeSet<AppSound>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            volume: 100,
            disabled_sounds: BTreeSet::new(),
        }
    }
}

fn deserialize_volume<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    Ok(i64::deserialize(deserializer)?.clamp(0, 100) as u8)
}

fn deserialize_disabled_sounds<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeSet<AppSound>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredSound {
        Sound(AppSound),
        Unknown(serde::de::IgnoredAny),
    }

    Ok(Vec::<StoredSound>::deserialize(deserializer)?
        .into_iter()
        .filter_map(|sound| match sound {
            StoredSound::Sound(sound) => Some(sound),
            StoredSound::Unknown(_) => None,
        })
        .collect())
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
