//! What a call tells the user when something goes wrong, without the words:
//! the interface words these in its language. [`Display`](std::fmt::Display)
//! is the English for the log.

use std::fmt;

/// What our power level does not let us do with a room's call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallBlock {
    Start,
    Join,
}

/// A non-fatal problem of the running call worth telling the user about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallNotice {
    NoSpeakers,
    CameraStopped,
    PreviousCameraNotRestarted,
    /// Our screen share ended without us stopping it: the picker was
    /// cancelled, or the system refused or lost the capture.
    ScreenShareEnded,
    /// Nobody can take our media key: this device is not verified, and only
    /// verified devices get keys.
    UnverifiedDevice,
}

/// Why something the user asked a call to do did not work. Travels in an
/// `anyhow::Error`, as the error or as its context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallFailure {
    Unsupported,
    NotInCall,
    CallEnded,
    NotConnected,
    Denied(CallBlock),
    NoCallService,
    JoinFailed(String),
    RoomStateUnreadable(String),
    PublishMicrophone,
    PublishScreenShare,
    ScreenCaptureUnavailable,
    /// The screen or window that was chosen is not there to be shared.
    ShareSourceGone,
    SoundboardDeafened,
    ClipEmpty,
    ClipPlaying,
    ClipCooldown,
    NoCamera,
    CameraList,
    CameraStart,
    CameraSelection,
    CameraVideo,
    CameraPublish,
    CameraSend,
    CameraPermission,
    CameraPlatform,
    AudioDeviceGone,
    SystemSoundStopped,
    SystemSoundUnsupported,
    SystemSoundNeedsMacos,
    NoSoundServer,
    HandBeforeJoining,
    HandsDisabled,
    /// With the reason.
    RaiseHand(String),
    LowerHand(String),
    ReactBeforeJoining,
    ReactionsDisabled,
    /// With the reason.
    SendReaction(String),
}

impl fmt::Display for CallBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Start => "You need permission to start calls in this room.",
            Self::Join => "You need permission to join calls in this room.",
        })
    }
}

impl fmt::Display for CallNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSpeakers => "No speakers available: you cannot hear the call.",
            Self::CameraStopped => "The camera stopped. Turn it on to try again.",
            Self::PreviousCameraNotRestarted => "The previous camera could not be restarted.",
            Self::ScreenShareEnded => {
                "The screen share ended: no screen was chosen, or the system stopped the capture."
            }
            Self::UnverifiedDevice => {
                "This device is not verified, so nobody in the call can hear or see you: calls \
                 only exchange keys with verified devices. Verify this device, or turn off \"Only \
                 verified devices\" in Settings \u{2192} Calls."
            }
        })
    }
}

impl fmt::Display for CallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Unsupported => "This build of Diddy was made without call support.",
            Self::NotInCall => "You are not in a call.",
            Self::CallEnded => "The call has ended.",
            Self::NotConnected => "The call is not connected.",
            Self::Denied(block) => return block.fmt(f),
            Self::NoCallService => {
                "This homeserver has no call service configured (no LiveKit focus)."
            }
            Self::JoinFailed(reason) => return write!(f, "Could not join the call: {reason}"),
            Self::RoomStateUnreadable(reason) => {
                return write!(f, "could not read the room's call state: {reason}");
            }
            Self::PublishMicrophone => "could not publish the microphone",
            Self::PublishScreenShare => "could not publish the screen share",
            Self::ScreenCaptureUnavailable => {
                "Screen capture is not available here (missing permission or display server support)."
            }
            Self::ShareSourceGone => "that screen or window is not there any more",
            Self::SoundboardDeafened => "Undeafen to use the soundboard.",
            Self::ClipEmpty => "The clip has no audio.",
            Self::ClipPlaying => "A soundboard clip is already playing.",
            Self::ClipCooldown => "Wait a second between clips.",
            Self::NoCamera => "No camera found.",
            Self::CameraList => "Could not list cameras",
            Self::CameraStart => "Could not start the camera",
            Self::CameraSelection => "Invalid camera selection",
            Self::CameraVideo => "The camera stopped delivering usable video",
            Self::CameraPublish => "Could not publish camera video",
            Self::CameraSend => "Could not send camera video",
            #[cfg(target_os = "ios")]
            Self::CameraPermission => "Allow Diddy to use the camera in the Settings app.",
            #[cfg(not(target_os = "ios"))]
            Self::CameraPermission => {
                "Allow Diddy to use the camera in System Settings → Privacy & Security → Camera."
            }
            Self::CameraPlatform => "Camera capture is unavailable on this platform.",
            Self::AudioDeviceGone => "The selected audio device is no longer available.",
            Self::SystemSoundStopped => "The sound capture stopped.",
            Self::SystemSoundUnsupported => {
                "Sharing the system sound is not available on this system."
            }
            Self::SystemSoundNeedsMacos => "Sharing the system sound needs macOS 14.2 or later.",
            Self::NoSoundServer => "No PulseAudio or PipeWire sound server was found.",
            Self::HandBeforeJoining => "You can raise your hand once you are in the call.",
            Self::HandsDisabled => "Raised hands are turned off in this call.",
            Self::RaiseHand(reason) => return write!(f, "Could not raise your hand: {reason}"),
            Self::LowerHand(reason) => return write!(f, "Could not lower your hand: {reason}"),
            Self::ReactBeforeJoining => "You can react once you are in the call.",
            Self::ReactionsDisabled => "Reactions are turned off in this call.",
            Self::SendReaction(reason) => {
                return write!(f, "Could not send your reaction: {reason}");
            }
        };
        f.write_str(text)
    }
}

impl std::error::Error for CallFailure {}
