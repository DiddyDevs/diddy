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
    pub const MESSAGE_SEARCH: u32 = 46;
    pub const EXPLORE_ROOMS: u32 = 47;
    pub const CREATE_SPACE: u32 = 48;
    pub const NOTIFICATIONS_INBOX: u32 = 49;
    pub const VOICE_MESSAGES: u32 = 54;
    pub const STICKERS: u32 = 55;
    pub const PASSWORD_RESET: u32 = 57;
    pub const CONNECTIONS: u32 = 58;
}

/// The error every planned command returns. The text is shown to the user.
pub fn not_implemented(feature: &str, issue: u32) -> anyhow::Error {
    anyhow!("{feature} is not implemented yet (#{issue}).")
}

fn planned<T: Send + 'static>(feature: &'static str, issue: u32) -> CoreFuture<T> {
    Box::pin(async move { Err(not_implemented(feature, issue)) })
}

/// One message found by [`Core::search_messages`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub room_id: String,
    pub event_id: String,
    pub sender_id: String,
    pub sender_name: String,
    /// Milliseconds since the epoch.
    pub timestamp_ms: u64,
    /// Plain text around the match.
    pub snippet: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    /// Pass back to load the next page; `None` at the end.
    pub next_batch: Option<String>,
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

/// One saved connection profile of [`Core::connection_profiles`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    pub server: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublicRooms {
    pub rooms: Vec<PublicRoom>,
    pub next_batch: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateSpaceRequest {
    pub name: String,
    pub topic: Option<String>,
    pub public: bool,
    /// Local part of the public address; only for public spaces.
    pub address: Option<String>,
}

/// A recorded voice message, ready to upload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceClip {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub duration_ms: u64,
    /// Amplitude samples (0..=1024) for the waveform.
    pub waveform: Vec<u16>,
}

/// A sticker pack: the user's own, a room's or a global one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickerPack {
    pub id: String,
    pub name: String,
    pub stickers: Vec<StickerRef>,
}

/// One sticker of a pack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickerRef {
    pub shortcode: String,
    pub body: String,
    pub mxc_uri: String,
}

impl Core {
    /// Searches message text, in one room or in all rooms (#46).
    pub fn search_messages(
        &self,
        _query: String,
        _room_id: Option<String>,
        _next_batch: Option<String>,
    ) -> CoreFuture<SearchResults> {
        planned("Message search", issue::MESSAGE_SEARCH)
    }

    /// Lists public rooms and spaces of `server` (the own server when `None`) (#47).
    pub fn public_rooms(
        &self,
        _server: Option<String>,
        _query: Option<String>,
        _next_batch: Option<String>,
    ) -> CoreFuture<PublicRooms> {
        planned("The room directory", issue::EXPLORE_ROOMS)
    }

    /// Asks the homeserver to reset the password of `identifier` (#57).
    pub fn request_password_reset(&self, _identifier: String) -> CoreFuture<()> {
        planned("Password reset", issue::PASSWORD_RESET)
    }

    /// Lists the saved connection profiles (#58).
    pub fn connection_profiles(&self) -> CoreFuture<Vec<ConnectionProfile>> {
        planned("Connections", issue::CONNECTIONS)
    }

    /// Creates a space and returns its room id (#48).
    pub fn create_space(&self, _request: CreateSpaceRequest) -> CoreFuture<String> {
        planned("Creating a space", issue::CREATE_SPACE)
    }

    /// Uploads a recorded clip and sends it as a voice message (#54).
    pub fn send_voice_message(
        &self,
        _room_id: String,
        _clip: VoiceClip,
        _reply_to: Option<String>,
    ) -> CoreFuture<()> {
        planned("Voice messages", issue::VOICE_MESSAGES)
    }

    /// Sticker packs usable in a room (#55).
    pub fn sticker_packs(&self, _room_id: Option<String>) -> CoreFuture<Vec<StickerPack>> {
        planned("Stickers", issue::STICKERS)
    }

    /// Sends a sticker (#55).
    pub fn send_sticker(&self, _room_id: String, _sticker: StickerRef) -> CoreFuture<()> {
        planned("Stickers", issue::STICKERS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_feature_and_the_issue() {
        let err = not_implemented("Message search", issue::MESSAGE_SEARCH);
        assert_eq!(
            err.to_string(),
            "Message search is not implemented yet (#46)."
        );
    }
}
