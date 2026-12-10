//! Commands for features of the previous client whose backend is still open.
//!
//! The UI already calls these (issue #45: the look matches the previous
//! client, so every control it shows is wired). Until the linked issue lands
//! each command fails with [`not_implemented`]; replace the body, keep the
//! signature. Request and result types are final, so the UI does not change.
//!
//! A new one looks like this:
//!
//! ```ignore
//! impl Core {
//!     /// Lists the user's polls (#N).
//!     pub fn polls(&self) -> CoreFuture<Vec<Poll>> {
//!         planned("Polls", issue::POLLS)
//!     }
//! }
//! ```

use anyhow::anyhow;

use crate::service::{Core, CoreFuture};

/// Issue numbers of the open backends.
pub mod issue {
    /// Profile card and badges (draft PR #11 has the core half).
    pub const PROFILE_CARD: u32 = 108;
    /// WebAssembly plugins (draft PR #8), later than 0.1.0.
    pub const PLUGINS: u32 = 107;
    pub const OWN_PROFILE: u32 = 74;
    pub const DEVICES: u32 = 75;
    pub const IGNORED_USERS: u32 = 76;
    pub const CONTACT_INFO: u32 = 77;
    pub const ACCOUNT_DATA: u32 = 78;
    pub const SILENT_NOTIFICATIONS: u32 = 79;
    pub const EMOJI_PACKS: u32 = 80;
    pub const KEY_EXPORT: u32 = 81;
    pub const TRANSLATIONS: u32 = 82;
    pub const AGENT_WATCH: u32 = 83;
    pub const PUSH_TO_TALK: u32 = 84;
    pub const SETTINGS_SYNC: u32 = 85;
    pub const CLEAR_CACHE: u32 = 86;
    pub const CALL_REACTIONS: u32 = 87;
    pub const CALL_VOLUMES: u32 = 88;
    pub const WATCH_TOGETHER: u32 = 89;
    pub const CALL_COMPANION: u32 = 90;
    /// The soundboard and the other app sounds.
    pub const APP_SOUNDS: u32 = 109;
    /// Settings that are stored but not applied yet.
    pub const STORED_SETTINGS: u32 = 112;
}

/// The error every planned command returns. The text is shown to the user.
pub fn not_implemented(feature: &str, issue: u32) -> anyhow::Error {
    anyhow!("{feature} is not implemented yet (#{issue}).")
}

/// The body of a planned command.
fn planned<T: Send + 'static>(feature: &'static str, issue: u32) -> CoreFuture<T> {
    Box::pin(async move { Err(not_implemented(feature, issue)) })
}

/// The signed-in user's profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnProfile {
    pub display_name: Option<String>,
    /// MXC URI of the profile picture.
    pub avatar_url: Option<String>,
}

/// One of the account's devices (sessions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub device_id: String,
    pub display_name: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub last_seen_ts: Option<u64>,
    pub last_seen_ip: Option<String>,
    /// `None` while the server's key query has not answered.
    pub verified: Option<bool>,
    pub is_current: bool,
}

/// An email address or phone number of the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThirdPartyId {
    /// `email` or `msisdn`.
    pub medium: String,
    pub address: String,
}

/// Which notifications a [`NotifyMode`] applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyTarget {
    DirectChats,
    DirectChatsEncrypted,
    Rooms,
    RoomsEncrypted,
    MentionUserId,
    ContainsDisplayName,
    ContainsUsername,
    MentionRoom,
    ContainsRoom,
}

/// How a kind of message notifies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyMode {
    Sound,
    /// Notifies without a sound.
    Silent,
    Off,
}

impl Core {
    /// The signed-in user's display name and profile picture (#74).
    pub fn own_profile(&self) -> CoreFuture<OwnProfile> {
        planned("The profile", issue::OWN_PROFILE)
    }

    /// An empty name removes the display name (#74).
    pub fn set_display_name(&self, _name: String) -> CoreFuture<()> {
        planned("Changing the display name", issue::OWN_PROFILE)
    }

    /// Uploads the picture at `path` as the profile picture (#74).
    pub fn set_avatar(&self, _path: std::path::PathBuf) -> CoreFuture<()> {
        planned("Changing the profile picture", issue::OWN_PROFILE)
    }

    pub fn remove_avatar(&self) -> CoreFuture<()> {
        planned("Removing the profile picture", issue::OWN_PROFILE)
    }

    /// The account's devices, the current one included (#75).
    pub fn devices(&self) -> CoreFuture<Vec<DeviceInfo>> {
        planned("The device list", issue::DEVICES)
    }

    pub fn rename_device(&self, _device_id: String, _name: String) -> CoreFuture<()> {
        planned("Renaming a device", issue::DEVICES)
    }

    /// Signs the devices out. Needs the account password, or the issuer's
    /// account page for OAuth sessions (#75).
    pub fn delete_devices(
        &self,
        _device_ids: Vec<String>,
        _password: Option<String>,
    ) -> CoreFuture<()> {
        planned("Signing out devices", issue::DEVICES)
    }

    /// Matrix IDs on the account's ignore list (#76).
    pub fn ignored_users(&self) -> CoreFuture<Vec<String>> {
        planned("The list of blocked users", issue::IGNORED_USERS)
    }

    pub fn ignore_user(&self, _user_id: String) -> CoreFuture<()> {
        planned("Blocking users", issue::IGNORED_USERS)
    }

    pub fn unignore_user(&self, _user_id: String) -> CoreFuture<()> {
        planned("Unblocking users", issue::IGNORED_USERS)
    }

    /// The account's email addresses and phone numbers (#77).
    pub fn third_party_ids(&self) -> CoreFuture<Vec<ThirdPartyId>> {
        planned("Contact information", issue::CONTACT_INFO)
    }

    /// Whether email notifications are on; `None` without an email address (#77).
    pub fn email_notifications(&self) -> CoreFuture<Option<bool>> {
        planned("Email notification", issue::CONTACT_INFO)
    }

    pub fn set_email_notifications(&self, _enabled: bool) -> CoreFuture<()> {
        planned("Email notification", issue::CONTACT_INFO)
    }

    /// Sets how a kind of message notifies, silent mode included (#79).
    pub fn set_notify_mode(&self, _target: NotifyTarget, _mode: NotifyMode) -> CoreFuture<()> {
        planned(
            "Changing this notification rule",
            issue::SILENT_NOTIFICATIONS,
        )
    }

    /// Types of the account data events of the account or of one room (#78).
    pub fn account_data_types(&self, _room_id: Option<String>) -> CoreFuture<Vec<String>> {
        planned("The account data editor", issue::ACCOUNT_DATA)
    }

    /// The content of one account data event as JSON text (#78).
    pub fn account_data(
        &self,
        _room_id: Option<String>,
        _event_type: String,
    ) -> CoreFuture<Option<String>> {
        planned("The account data editor", issue::ACCOUNT_DATA)
    }

    pub fn set_account_data(
        &self,
        _room_id: Option<String>,
        _event_type: String,
        _content: String,
    ) -> CoreFuture<()> {
        planned("The account data editor", issue::ACCOUNT_DATA)
    }

    /// Writes the room keys to an encrypted file (#81).
    pub fn export_room_keys(
        &self,
        _path: std::path::PathBuf,
        _passphrase: String,
    ) -> CoreFuture<()> {
        planned("Exporting encryption keys", issue::KEY_EXPORT)
    }

    /// Reads room keys from a file; returns how many were imported (#81).
    pub fn import_room_keys(
        &self,
        _path: std::path::PathBuf,
        _passphrase: String,
    ) -> CoreFuture<u64> {
        planned("Importing encryption keys", issue::KEY_EXPORT)
    }

    /// Adds an image to the user's own emoji pack (#80).
    pub fn add_user_pack_image(
        &self,
        _shortcode: String,
        _path: std::path::PathBuf,
    ) -> CoreFuture<()> {
        planned("Editing the emoji pack", issue::EMOJI_PACKS)
    }

    pub fn remove_user_pack_image(&self, _shortcode: String) -> CoreFuture<()> {
        planned("Editing the emoji pack", issue::EMOJI_PACKS)
    }

    /// Turns a room's pack on or off for every room (#80).
    pub fn set_global_pack(&self, _room_id: String, _enabled: bool) -> CoreFuture<()> {
        planned("Global emoji packs", issue::EMOJI_PACKS)
    }

    /// Writes a template with every interface text for translators (#82).
    pub fn export_translation_template(&self, _path: std::path::PathBuf) -> CoreFuture<()> {
        planned("Translating the interface", issue::TRANSLATIONS)
    }

    /// Loads a translated language file; returns the language's name (#82).
    pub fn load_language_file(&self, _path: std::path::PathBuf) -> CoreFuture<String> {
        planned("Translating the interface", issue::TRANSLATIONS)
    }

    /// Deletes the local copy of the account's data and syncs again (#86).
    pub fn clear_cache(&self) -> CoreFuture<()> {
        planned("Clearing the cache", issue::CLEAR_CACHE)
    }

    /// Stores the shared settings in account data (#85).
    pub fn push_synced_settings(&self, _json: String) -> CoreFuture<()> {
        planned("Syncing settings between devices", issue::SETTINGS_SYNC)
    }

    /// The shared settings of the account, if any (#85).
    pub fn pull_synced_settings(&self) -> CoreFuture<Option<String>> {
        planned("Syncing settings between devices", issue::SETTINGS_SYNC)
    }

    /// Installed plugins (#107).
    pub fn plugins(&self) -> CoreFuture<Vec<PluginInfo>> {
        planned("Plugins", issue::PLUGINS)
    }

    /// Installs a plugin from a file on disk (#107).
    pub fn install_plugin(&self, _path: std::path::PathBuf) -> CoreFuture<()> {
        planned("Plugins", issue::PLUGINS)
    }

    /// Whether the profile card is shared with others and where it is
    /// stored (#108).
    pub fn profile_data_room(&self) -> CoreFuture<Option<String>> {
        planned("The profile card", issue::PROFILE_CARD)
    }

    /// Creates the hidden room that carries profile cards (#108).
    pub fn create_profile_data_room(&self, _name: String) -> CoreFuture<String> {
        planned("The profile card", issue::PROFILE_CARD)
    }
}

/// A plugin as the plugin settings list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    /// Ships with the app.
    pub built_in: bool,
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
        planned("Per-person volume", issue::CALL_VOLUMES)
    }

    /// Starts watching a video together with the call (#89).
    pub fn start_watch_together(&self, _url: String) -> CoreFuture<()> {
        planned("Watch together", issue::WATCH_TOGETHER)
    }

    pub fn stop_watch_together(&self) -> CoreFuture<()> {
        planned("Watch together", issue::WATCH_TOGETHER)
    }

    /// Plays a soundboard clip into the call (#109).
    pub fn play_soundboard_clip(&self, _clip_id: String) -> CoreFuture<()> {
        planned("The soundboard", issue::APP_SOUNDS)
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
        let err = not_implemented("Creating a space", 48);
        assert_eq!(
            err.to_string(),
            "Creating a space is not implemented yet (#48)."
        );
    }
}
