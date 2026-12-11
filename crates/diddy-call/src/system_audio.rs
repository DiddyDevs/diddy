//! The sound of the computer, shared along with the screen: everything it
//! plays except Diddy itself, or the others would hear the call echoed back.
//!
//! * Linux: PulseAudio, or PipeWire through `pipewire-pulse`, with one monitor
//!   stream per application ([`linux`]).
//! * macOS and Windows: not yet (#296).

use anyhow::Result;

use crate::pcm::FRAME_SAMPLES;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", test))]
mod mix;
#[cfg(any(target_os = "linux", test))]
mod ownership;

/// The sound is captured in stereo, at the call's 48 kHz.
pub(crate) const CHANNELS: usize = 2;
/// Frames of one block: 10 ms.
pub(crate) const BLOCK_FRAMES: usize = FRAME_SAMPLES;
/// Interleaved samples of one block.
#[cfg(any(target_os = "linux", test))]
pub(crate) const BLOCK_SAMPLES: usize = BLOCK_FRAMES * CHANNELS;

/// A running capture. Dropping it stops it.
pub(crate) trait SystemAudioCapture: Send {
    /// Blocks of [`BLOCK_SAMPLES`] interleaved samples. Blocks are dropped,
    /// not queued, when the receiver falls behind. The channel closes when
    /// the capture ends by itself.
    fn blocks(&self) -> async_channel::Receiver<Vec<i16>>;

    /// Why it ended, once [`Self::blocks`] has closed.
    fn failure(&self) -> Option<String>;
}

/// Starts capturing. Blocks until the sound system has answered, so call it
/// from a blocking thread. The error is fit for the user.
pub(crate) fn start() -> Result<Box<dyn SystemAudioCapture>> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(linux::PulseCapture::start()?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        anyhow::bail!("Sharing the system sound is not available on this system yet.")
    }
}
