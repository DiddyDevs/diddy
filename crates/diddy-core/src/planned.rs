//! Commands for features of the previous client whose backend is still open.
//!
//! The UI already calls these (issue #45: the look matches the previous
//! client, so every control it shows is wired). Until the linked issue lands
//! each command fails with [`not_implemented`]; replace the body, keep the
//! signature. Request and result types are final, so the UI does not change.

use anyhow::anyhow;

use crate::service::{Core, CoreFuture};

/// Issue numbers of the open backends.
pub mod issue {
    pub const EXPLORE_ROOMS: u32 = 47;
    pub const CALL_REACTIONS: u32 = 87;
    pub const CALL_VOLUME: u32 = 88;
    pub const WATCH_TOGETHER: u32 = 89;
    pub const CALL_COMPANION: u32 = 90;
    /// Soundboard: draft pull request, not an issue.
    pub const SOUNDBOARD: u32 = 7;
}

/// The error every planned command returns. The text is shown to the user.
pub fn not_implemented(feature: &str, issue: u32) -> anyhow::Error {
    anyhow!("{feature} is not implemented yet (#{issue}).")
}

fn planned<T: Send + 'static>(feature: &'static str, issue: u32) -> CoreFuture<T> {
    Box::pin(async move { Err(not_implemented(feature, issue)) })
}

/// One entry of the public room directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicRoom {
    pub room_id: String,
    pub name: Option<String>,
    pub alias: Option<String>,
    pub topic: Option<String>,
    pub avatar_url: Option<String>,
    pub member_count: u64,
    pub is_space: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublicRooms {
    pub rooms: Vec<PublicRoom>,
    pub next_batch: Option<String>,
}

impl Core {
    /// Lists public rooms and spaces of `server` (the own server when `None`) (#47).
    pub fn public_rooms(
        &self,
        _server: Option<String>,
        _query: Option<String>,
        _next_batch: Option<String>,
    ) -> CoreFuture<PublicRooms> {
        planned("The room directory", issue::EXPLORE_ROOMS)
    }
}

impl Core {
    /// Sends an emoji reaction in the call (#87).
    pub fn send_call_reaction(&self, _emoji: String) -> CoreFuture<()> {
        planned("Call reactions", issue::CALL_REACTIONS)
    }

    /// Raises or lowers our hand in the call (#87).
    pub fn set_call_hand_raised(&self, _raised: bool) -> CoreFuture<()> {
        planned("Raising a hand", issue::CALL_REACTIONS)
    }

    /// Sets, for us only, how loud a participant's voice (`screen_share`
    /// false) or screen share is, from 0.0 to 1.0 (#88).
    pub fn set_call_participant_volume(
        &self,
        _member_id: String,
        _screen_share: bool,
        _volume: f32,
    ) -> CoreFuture<()> {
        planned("Per-person volume", issue::CALL_VOLUME)
    }

    /// Starts watching a video together with the call (#89).
    pub fn start_watch_together(&self, _url: String) -> CoreFuture<()> {
        planned("Watch together", issue::WATCH_TOGETHER)
    }

    pub fn stop_watch_together(&self) -> CoreFuture<()> {
        planned("Watch together", issue::WATCH_TOGETHER)
    }

    /// Plays a soundboard clip into the call (PR #7).
    pub fn play_soundboard_clip(&self, _clip_id: String) -> CoreFuture<()> {
        planned("The soundboard", issue::SOUNDBOARD)
    }

    /// Connects a phone as camera and microphone of the call (#90).
    pub fn start_call_companion(&self) -> CoreFuture<()> {
        planned(
            "Using the phone as camera and microphone",
            issue::CALL_COMPANION,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_feature_and_the_issue() {
        let err = not_implemented("The room directory", issue::EXPLORE_ROOMS);
        assert_eq!(
            err.to_string(),
            "The room directory is not implemented yet (#47)."
        );
    }
}
