//! Diddy's group calls: a thin adapter between Element's MatrixRTC SDK
//! (`matrix-rust-rtc`) and the UI.
//!
//! The SDK does the protocol work: MSC4143 membership, media-key exchange over
//! Olm, the SFU token exchange and the E2EE LiveKit connection. This crate
//! adds what a desktop app has to bring itself:
//!
//! * [`model`] and [`view`]: the roster and session as plain data for the UI;
//! * [`video`]: I420 to BGRA conversion for painting; [`pcm`]: resampling and
//!   mixing of call audio;
//! * [`session`] (feature `livekit`, on by default): joins a call, runs the
//!   microphone and speakers ([`audio`]) and screen capture ([`screen`]), and
//!   reports changes as [`CallEvent`]s.
//!
//! No GPUI and no `matrix-sdk` types in the public data types.

pub mod model;
pub mod pcm;
pub mod video;
pub mod view;

#[cfg(feature = "livekit")]
pub mod audio;
#[cfg(feature = "livekit")]
pub mod screen;
#[cfg(feature = "livekit")]
pub mod session;

/// Whether this build can capture a camera. The SDK takes camera frames from
/// the host, and no platform capture backend is wired up yet, so this stays
/// `false` and the UI disables the button. [`session::CallSession::publish_camera_frame`]
/// is where a backend would push frames.
pub const CAMERA_CAPTURE_AVAILABLE: bool = false;

pub use view::{
    AudioDevice, AudioDevices, CallEvent, CallParticipant, CallSessionView, CallStatus, FrameSlot,
    ShareSource, VideoFrame, VideoSource, VideoStream,
};
