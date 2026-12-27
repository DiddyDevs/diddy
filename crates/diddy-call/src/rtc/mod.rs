//! Drives the calls of `diddy-rtc`: runs its requests over the Matrix SDK and its connections over
//! LiveKit.

pub mod call;
#[cfg(feature = "livekit")]
pub mod livekit;
pub mod matrix;
#[cfg(feature = "livekit")]
pub mod native;
