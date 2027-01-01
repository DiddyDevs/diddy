//! What the plugin tells its page's video player and what the player reports back. The
//! commands become IFrame API calls of the embedded YouTube player (`page`); the page forwards
//! that player's messages as they are.

use crate::youtube::{PlayerMessage, parse_player_message};

/// What the player is told to do.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerCommand {
    /// Show this video from `start` seconds on and forget the previous one.
    Load {
        video_id: String,
        start: f64,
    },
    /// Remove the video; the page goes dark and silent.
    Unload,
    /// Ask the player for its events; once, after it answered the first time.
    Listen,
    Play,
    Pause,
    SeekTo(f64),
    SetRate(f64),
    /// 0..=100
    SetVolume(u8),
    Mute,
    Unmute,
    /// A quality name of the IFrame API (a hint at most).
    SetQuality(String),
    /// Show a readable error over the video: YouTube's error code.
    ShowError(i32),
    ClearError,
    /// The page's own texts, in the interface language.
    Texts,
}

/// What the player tells us.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerReport {
    /// A page started listening (opened or reloaded): it shows nothing yet.
    Connected,
    /// A message of the YouTube player.
    Message(PlayerMessage),
}

impl PlayerReport {
    /// A message as Diddy forwards it; `None` for one the plugin does not know.
    pub fn from_message(data: &str) -> Option<Self> {
        parse_player_message(data).map(Self::Message)
    }
}
