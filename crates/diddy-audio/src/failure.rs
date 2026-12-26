//! What to tell the user when a sound or a recording does not work, without
//! the words: the interface words these in its language.
//! [`Display`](std::fmt::Display) is the English for the log.

use std::fmt;

/// Travels in an `anyhow::Error`, as the error or as its context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioFailure {
    /// Not a format for an own sound.
    SoundFormat,
    SoundTooLarge {
        kilobytes: u64,
    },
    /// The file has the right name, but it does not play.
    Unusable,
    /// A stored file that played once.
    Damaged,
    Unreadable,
    NoSpace,
    /// The own sound that is replaced or reset could not be deleted.
    PreviousSoundStays,
    /// Not a format for the soundboard.
    ClipFormat,
    ClipTooLarge {
        megabytes: u64,
    },
    TooLong {
        seconds: usize,
    },
    NoMicrophone,
    RecordingFailed,
}

impl fmt::Display for AudioFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SoundFormat => f.write_str("not an audio file for an app sound"),
            Self::SoundTooLarge { kilobytes } => write!(f, "larger than {kilobytes} KB"),
            Self::Unusable => f.write_str("the file cannot be used"),
            Self::Damaged => f.write_str("the file is damaged"),
            Self::Unreadable => f.write_str("the file could not be read"),
            Self::NoSpace => f.write_str("could not store the sound"),
            Self::PreviousSoundStays => f.write_str("could not remove the previous own sound"),
            Self::ClipFormat => f.write_str("soundboard clips must be Ogg, MP3, WAV or FLAC"),
            Self::ClipTooLarge { megabytes } => write!(f, "larger than {megabytes} MB"),
            Self::TooLong { seconds } => write!(f, "longer than {seconds} seconds"),
            Self::NoMicrophone => f.write_str("no microphone found"),
            Self::RecordingFailed => f.write_str("the recording failed"),
        }
    }
}

impl std::error::Error for AudioFailure {}

/// `error` of a file that was chosen: what the decoder says is only a detail,
/// but a failure of our own stays as it is.
pub(crate) fn unusable(error: anyhow::Error) -> anyhow::Error {
    if error.is::<AudioFailure>() {
        error
    } else {
        error.context(AudioFailure::Unusable)
    }
}
