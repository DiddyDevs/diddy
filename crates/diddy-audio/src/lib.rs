//! App sounds, local soundboard playback and voice message recording,
//! independent of the UI and Matrix.

#[cfg(target_family = "wasm")]
mod browser_storage;
mod custom_sounds;
mod decode;
pub mod devices;
mod failure;
mod feed;
#[cfg(test)]
mod hostile;
mod in_use;
mod mp4;
mod notification;
mod playback;
#[cfg(not(target_family = "wasm"))]
mod recorder;
#[cfg(target_family = "wasm")]
#[path = "browser_recorder.rs"]
mod recorder;
mod soundboard;
mod synthesis;
mod track;
mod voice_encode;
mod window;

use std::collections::HashSet;
use std::num::{NonZeroU16, NonZeroU32};

/// A channel count and a sample rate as rodio takes them. Sound has at least
/// one of each, so a zero counts as one.
pub(crate) fn rodio_format(channels: u16, rate: u32) -> (rodio::ChannelCount, rodio::SampleRate) {
    (
        NonZeroU16::new(channels).unwrap_or(NonZeroU16::MIN),
        NonZeroU32::new(rate).unwrap_or(NonZeroU32::MIN),
    )
}

pub use custom_sounds::{CustomSounds, MAX_CUSTOM_SOUND_BYTES};
pub use decode::PcmClip;
pub use failure::AudioFailure;
pub use feed::{PcmFeed, SoundLength};
pub use in_use::{Device, in_use};
#[cfg(target_os = "ios")]
pub use in_use::{allow_capture_feedback, call_capture, on_capture_release};
pub use notification::notification_wav;
pub use playback::AudioPlayer;
pub use recorder::{Stopped, VoiceRecorder, VoiceRecording};
pub use soundboard::{
    Added, Clip, ClipId, DownloadedClip, MAX_NAME_CHARS, Soundboard, clip_name, prepare_download,
};
pub use track::{MAX_TRACK_SAMPLES, TrackHandle, TrackPcm, decode_track};
pub use voice_encode::downmix_selected;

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
    /// Invited to a room.
    Invitation,
    /// Repeats like [`AppSound::CallRinging`] while an outgoing call rings.
    CallRingback,
    CallDeclined,
    ConnectionLost,
    CameraOn,
    CameraOff,
    ScreenShareOn,
    ScreenShareOff,
    PushToTalkOn,
    PushToTalkOff,
    MicrophoneChanged,
    /// Someone else joins the call.
    ParticipantJoin,
    /// Someone else leaves the call.
    ParticipantLeave,
}

impl AppSound {
    /// Every sound, in the order of the settings page.
    pub const ALL: [AppSound; 23] = [
        AppSound::Message,
        AppSound::Mention,
        AppSound::Invitation,
        AppSound::CallRinging,
        AppSound::CallRingback,
        AppSound::CallJoin,
        AppSound::Notification,
        AppSound::ParticipantJoin,
        AppSound::ParticipantLeave,
        AppSound::CallLeave,
        AppSound::CallDeclined,
        AppSound::ConnectionLost,
        AppSound::Mute,
        AppSound::Unmute,
        AppSound::Deafen,
        AppSound::Undeafen,
        AppSound::CameraOn,
        AppSound::CameraOff,
        AppSound::ScreenShareOn,
        AppSound::ScreenShareOff,
        AppSound::PushToTalkOn,
        AppSound::PushToTalkOff,
        AppSound::MicrophoneChanged,
    ];

    /// Stable name used in the settings file.
    pub const fn id(self) -> &'static str {
        match self {
            AppSound::Message => "message",
            AppSound::Mention => "mention",
            AppSound::Notification => "notification",
            AppSound::CallRinging => "ringing",
            AppSound::CallJoin => "call-join",
            AppSound::CallLeave => "call-leave",
            AppSound::Mute => "mute",
            AppSound::Unmute => "unmute",
            AppSound::Deafen => "deafen",
            AppSound::Undeafen => "undeafen",
            AppSound::Invitation => "invitation",
            AppSound::CallRingback => "ringback",
            AppSound::CallDeclined => "call-declined",
            AppSound::ConnectionLost => "connection-lost",
            AppSound::CameraOn => "camera-on",
            AppSound::CameraOff => "camera-off",
            AppSound::ScreenShareOn => "screen-share-on",
            AppSound::ScreenShareOff => "screen-share-off",
            AppSound::PushToTalkOn => "ptt-on",
            AppSound::PushToTalkOff => "ptt-off",
            AppSound::MicrophoneChanged => "microphone-changed",
            AppSound::ParticipantJoin => "participant-join",
            AppSound::ParticipantLeave => "participant-leave",
        }
    }

    /// Whether the sound repeats until stopped with [`AudioPlayer::stop`].
    pub const fn repeats(self) -> bool {
        matches!(self, AppSound::CallRinging | AppSound::CallRingback)
    }

    pub fn from_id(id: &str) -> Option<AppSound> {
        AppSound::ALL.into_iter().find(|sound| sound.id() == id)
    }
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
