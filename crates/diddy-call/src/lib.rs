//! Diddy's group calls, between the rules of `diddy-rtc` and the UI.
//!
//! `diddy-rtc` knows the protocol: memberships, media keys, tokens and which
//! media servers to connect to. This crate does what it says over the Matrix
//! SDK and LiveKit ([`rtc`]) and adds what a desktop app has to bring itself:
//!
//! * [`model`] and [`view`]: the roster and session as plain data for the UI;
//!   [`reactions`]: the emoji on the tiles;
//! * [`video`]: I420 to BGRA conversion for painting; [`pcm`]: resampling and
//!   mixing of call audio;
//! * [`session`] (feature `livekit`, on by default): joins a call, runs the
//!   microphone and speakers ([`audio`]) and screen capture ([`screen`]), and
//!   reports changes as [`CallEvent`]s;
//! * [`observe`] (`livekit`): who is in a call we have not joined.
//!
//! No GPUI and no `matrix-sdk` types in the public data types.

#[cfg(any(feature = "livekit", test))]
mod early_camera;
#[cfg(any(feature = "livekit", test))]
mod encoder_demand;
pub mod event_types;
mod failure;
#[cfg(feature = "test-control")]
pub mod meter;
pub mod model;
pub mod pcm;
pub mod reactions;
pub mod share_quality;
#[cfg(any(feature = "livekit", target_family = "wasm", test))]
mod share_watch;
#[cfg(any(feature = "livekit", test))]
mod soundboard;
#[cfg(feature = "test-control")]
mod test_wav;
pub mod video;
#[cfg(any(feature = "livekit", target_family = "wasm", test))]
mod video_demand;
pub mod view;

#[cfg(feature = "livekit")]
pub mod audio;
#[cfg(feature = "livekit")]
mod away;
#[cfg(all(
    feature = "livekit",
    any(target_os = "ios", feature = "test-control", test)
))]
mod broadcast;
#[cfg(any(target_family = "wasm", all(test, feature = "livekit")))]
mod browser_rules;
#[cfg(feature = "livekit")]
#[cfg_attr(
    not(any(
        target_os = "ios",
        target_os = "linux",
        target_os = "macos",
        target_os = "windows"
    )),
    path = "camera_unsupported.rs"
)]
mod camera;
#[cfg(all(feature = "livekit", target_os = "ios"))]
pub use away::set_away;
#[cfg(all(feature = "livekit", target_os = "ios"))]
pub use camera::{Held, set_held};
#[cfg(feature = "livekit")]
mod microphone;

/// The camera follows the phone's interface and app lifecycle. Desktop
/// capture keeps running independently of window activation.
#[cfg(feature = "livekit")]
pub mod phone_camera {
    #[cfg(target_os = "ios")]
    pub use super::{Held, set_away, set_held};

    #[cfg(not(target_os = "ios"))]
    pub fn set_away(_away: bool) {}
}
#[cfg(any(feature = "livekit", target_family = "wasm"))]
pub mod observe;
#[cfg(feature = "livekit")]
mod ping;
#[cfg(any(feature = "livekit", target_family = "wasm"))]
mod rtc;
#[cfg(feature = "livekit")]
pub mod screen;
#[cfg(target_family = "wasm")]
#[path = "browser/mod.rs"]
pub mod session;
#[cfg(feature = "livekit")]
pub mod session;
#[cfg(feature = "livekit")]
mod system_audio;

/// Whether this build includes a native camera backend.
pub const CAMERA_CAPTURE_AVAILABLE: bool = cfg!(target_family = "wasm")
    || cfg!(all(
        feature = "livekit",
        any(
            target_os = "ios",
            target_os = "linux",
            target_os = "macos",
            target_os = "windows"
        )
    ));

/// Whether this build, on this system, can share the system's sound along with
/// a screen share. Without it the app offers no switch for it.
pub fn system_audio_supported() -> bool {
    #[cfg(feature = "livekit")]
    {
        static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *SUPPORTED.get_or_init(system_audio::supported)
    }
    #[cfg(not(feature = "livekit"))]
    {
        cfg!(target_family = "wasm")
    }
}

pub use failure::{CallBlock, CallFailure, CallNotice};
pub use view::{
    AudioDevices, CallAudio, CallEndReason, CallEvent, CallMember, CallParticipant,
    CallSessionView, CallStatus, ClipAudio, Drawn, FrameSlot, KeyProblem, MediaDevice, MicProblem,
    NoiseSuppressionLevel, ProcessingConfig, ShareSource, SystemSoundState, VideoFrame,
    VideoSource, VideoStream, VoiceSettings,
};
