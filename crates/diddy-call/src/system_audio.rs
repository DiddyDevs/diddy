//! The sound of the computer, shared along with the screen: everything it
//! plays except Diddy itself, or the others would hear the call echoed back.
//!
//! * Linux: PulseAudio, or PipeWire through `pipewire-pulse`, with one monitor
//!   stream per application ([`linux`]).
//! * macOS 14.2 and later: a Core Audio process tap (`core_audio`).
//! * Windows 10 version 2004 and later: WASAPI process loopback (`wasapi`).

use anyhow::Result;

use crate::pcm::FRAME_SAMPLES;

#[cfg(target_os = "macos")]
mod core_audio;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", test))]
mod mix;
#[cfg(any(target_os = "macos", target_os = "windows", test))]
mod native;
#[cfg(any(target_os = "linux", test))]
mod ownership;
#[cfg(any(target_os = "macos", test))]
mod tap_rules;
#[cfg(target_os = "windows")]
mod wasapi;

/// The sound is captured in stereo, at the call's 48 kHz.
pub(crate) const CHANNELS: usize = 2;
/// Frames of one block: 10 ms.
pub(crate) const BLOCK_FRAMES: usize = FRAME_SAMPLES;
/// Interleaved samples of one block.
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

/// Whether macOS `major.minor` can record other processes: Core Audio taps
/// came with 14.2.
#[cfg(any(target_os = "macos", test))]
fn macos_has_taps(major: i64, minor: i64) -> bool {
    (major, minor) >= (14, 2)
}

/// Whether this build of Windows has the process loopback client (Windows 10
/// version 2004). Older ones could only record everything, the call included.
#[cfg(any(target_os = "windows", test))]
fn windows_has_process_loopback(build: u32) -> bool {
    build >= 19041
}

/// Whether this system can record its sound without Diddy's.
pub(crate) fn supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        true
    }
    #[cfg(target_os = "macos")]
    {
        core_audio::supported()
    }
    #[cfg(target_os = "windows")]
    {
        windows_has_process_loopback(wasapi::build_number())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Starts capturing. Blocks until the sound system has answered, so call it
/// from a blocking thread. The error is fit for the user.
pub(crate) fn start() -> Result<Box<dyn SystemAudioCapture>> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(linux::PulseCapture::start()?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(native::ThreadCapture::start(core_audio::run)?))
    }
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(native::ThreadCapture::start(wasapi::run)?))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        anyhow::bail!("Sharing the system sound is not available on this system.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_systems_that_can_leave_diddy_out_offer_the_switch() {
        assert!(!macos_has_taps(13, 6));
        assert!(!macos_has_taps(14, 1));
        assert!(macos_has_taps(14, 2));
        assert!(macos_has_taps(15, 0));
        assert!(macos_has_taps(26, 0));
        assert!(!windows_has_process_loopback(18363), "Windows 10 1909");
        assert!(windows_has_process_loopback(19041), "Windows 10 2004");
        assert!(windows_has_process_loopback(22631), "Windows 11");
        assert!(!windows_has_process_loopback(0), "unknown");
    }
}
