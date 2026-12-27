//! Diddy's group calls: a thin adapter between Element's MatrixRTC SDK
//! (`matrix-rust-rtc`) and the UI.
//!
//! The SDK does the protocol work: MSC4143 membership, media-key exchange over
//! Olm, the SFU token exchange and the E2EE LiveKit connection. This crate
//! adds what a desktop app has to bring itself:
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
#[cfg(any(feature = "livekit", test))]
mod membership_hold;
#[cfg(feature = "test-control")]
pub mod meter;
pub mod model;
pub mod pcm;
pub mod reactions;
pub mod share_quality;
#[cfg(any(feature = "livekit", test))]
mod share_watch;
#[cfg(any(feature = "livekit", test))]
mod soundboard;
#[cfg(feature = "test-control")]
mod test_wav;
pub mod video;
#[cfg(any(feature = "livekit", test))]
mod video_demand;
pub mod view;

#[cfg(feature = "livekit")]
pub mod audio;
#[cfg(all(
    feature = "livekit",
    any(target_os = "ios", feature = "test-control", test)
))]
mod broadcast;
#[cfg(feature = "livekit")]
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos", target_os = "windows")),
    path = "camera_unsupported.rs"
)]
mod camera;
#[cfg(feature = "livekit")]
mod microphone;
#[cfg(any(feature = "livekit", target_family = "wasm"))]
pub mod observe;
#[cfg(feature = "livekit")]
mod ping;
#[cfg(any(feature = "livekit", target_family = "wasm"))]
#[allow(dead_code)] // Until the sessions use it.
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
    AudioDevice, AudioDevices, CallAudio, CallEndReason, CallEvent, CallMember, CallParticipant,
    CallSessionView, CallStatus, ClipAudio, Drawn, FrameSlot, KeyProblem, MediaDevice, MicProblem,
    NoiseSuppressionLevel, ProcessingConfig, ShareSource, SystemSoundState, VideoFrame,
    VideoSource, VideoStream, VoiceSettings,
};
