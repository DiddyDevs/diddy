//! What a "Save" of a file is at, as clicks and its download change it in any order.

use std::path::PathBuf;

/// What happened to the last "Save" of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveState {
    /// The place is being chosen. In the browser also while the file comes.
    Choosing,
    /// The file downloads, so far this many percent, if that is known.
    Saving(Option<u8>),
    /// "Cancel" was pressed and the download has not ended yet.
    Cancelling,
    Saved(PathBuf),
    Failed(String),
}

impl SaveState {
    /// Whether the save is still under way.
    pub fn is_saving(&self) -> bool {
        matches!(self, Self::Choosing | Self::Saving(_) | Self::Cancelling)
    }

    /// Whether "Save" starts one: a file is saved once at a time.
    pub fn may_start(state: Option<&Self>) -> bool {
        !state.is_some_and(Self::is_saving)
    }

    /// Whether there is a download that "Cancel" can stop.
    pub fn can_cancel(&self) -> bool {
        matches!(self, Self::Saving(_))
    }

    /// What "Cancel" makes of it, `None` if there is nothing to stop.
    pub fn cancelled(&self) -> Option<Self> {
        self.can_cancel().then_some(Self::Cancelling)
    }

    /// What the download being `percent` done makes of it, `None` if that shows nothing new.
    pub fn progressed(&self, percent: Option<u8>) -> Option<Self> {
        let next = Self::Saving(percent);
        (self.can_cancel() && *self != next).then_some(next)
    }

    /// What is left once the save is over, `None` for nothing. A file that was written is saved,
    /// also when "Cancel" came too late for it.
    pub fn ended(&self, result: Result<PathBuf, String>) -> Option<Self> {
        match result {
            Ok(path) => Some(Self::Saved(path)),
            Err(_) if *self == Self::Cancelling => None,
            Err(error) => Some(Self::Failed(error)),
        }
    }
}

#[cfg(test)]
mod spec;
