//! Playing a received video: reading an MP4 or QuickTime file, decoding its
//! H.264 track with OpenH264 or its H.265 track with `rusty_h265` into BGRA
//! frames at the size they are shown, and a thread that decodes ahead while the UI presents frames on a clock.
//!
//! The sound of a video is not handled here: `diddy-audio` decodes the AAC
//! track of the same file like any audio message, and its position is the
//! clock the frames follow.
//!
//! Everything that decides something (sample timing, where to start after a
//! seek, which frame is due, the frame size, the colour conversion) is a pure
//! function with tests; the decoder and the thread are thin glue.

mod boxes;
mod clock;
mod convert;
mod decoder;
#[cfg(not(target_family = "wasm"))]
mod h265;
mod hevc;
mod nal;
mod present;
mod ready;
mod stream;
mod table;
mod turn;

pub use clock::PlaybackClock;
pub use convert::fit_size;
pub use decoder::{Codec, Unsupported, VideoDecoder, VideoFile, VideoInfo};
pub use present::{FrameQueue, VideoFrame};
pub use ready::Readiness;
pub use stream::VideoStream;
