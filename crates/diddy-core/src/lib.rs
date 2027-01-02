// The SDK exposes Arc on all targets. Browser objects stay on the single web thread.
#![cfg_attr(target_family = "wasm", allow(clippy::arc_with_non_send_sync))]
//! Matrix logic without any UI dependency.
//!
//! The UI talks to [`Core`] through commands (futures) and receives
//! [`CoreEvent`]s, which carry plain data instead of matrix-sdk types.

pub mod account_data;
mod account_lists;
pub mod accounts;
pub mod agent_voice;
mod asked_state;
#[cfg(not(target_family = "wasm"))]
pub mod automation;
mod bot_announcements;
pub mod bot_card;
pub mod bot_commands;
mod broken_message;
mod call;
mod call_permissions;
pub mod call_volumes;
pub mod child_order;
pub mod closed_dms;
pub mod companion;
pub mod companion_phone;
mod companion_phone_service;
mod companion_service;
pub mod contact_info;
pub mod create_options;
pub mod create_space;
pub mod dates;
pub mod direct;
pub mod directory;
pub mod encryption;
mod encryption_service;
pub mod events;
mod faststart;
pub mod heif;
pub mod ignored_users;
pub mod image_limits;
pub mod inbox;
mod incoming_call;
mod incoming_call_service;
mod invite_details;
pub mod jump_to_time;
#[cfg(test)]
mod key_backup_test;
pub mod key_export;
pub mod keychain;
pub mod languages;
pub mod latest_message;
pub mod link_preview;
pub mod log_file;
pub mod log_filter;
pub mod log_redact;
pub mod matrix_id;
pub mod matrix_link;
pub mod media;
pub mod media_fetch;
pub mod media_message;
pub mod media_stream;
pub mod member_moderation;
pub mod membership;
pub mod message_actions;
mod message_preview;
pub mod moderation;
pub mod moving_picture;
pub mod music_card;
pub mod myinstants;
mod no_answer;
mod notifications;
pub mod notify_modes;
pub mod oauth;
pub mod onboarding;
mod other_servers;
pub mod outgoing;
pub mod password_reset;
pub mod paths;
mod pins;
pub mod planned;
pub mod plugin_host;
pub mod polls;
pub mod presence;
pub mod private_file;
pub mod private_reply;
pub mod profile;
pub mod profile_decor;
pub mod profile_layout;
pub mod profile_lock;
mod quotes;
mod reply_relation;
pub mod retention;
pub mod room_access;
pub mod room_address;
pub mod room_intro;
pub mod room_media;
pub mod room_notifications;
pub mod room_pack;
pub mod room_permissions;
pub mod room_settings;
mod room_state;
pub mod room_upgrade;
#[cfg(any(feature = "livekit", target_family = "wasm"))]
mod running_calls;
pub mod saved_messages;
pub mod scheduled;
pub mod search;
mod send_refused;
mod send_retry;
pub mod senders;
pub mod server_acl;
mod server_words;
mod service;
mod session;
mod session_end;
pub mod settings;
pub mod settings_file;
pub mod settings_sync;
mod shared_rooms;
pub mod slash_commands;
mod slots;
pub mod soundboard_sync;
pub mod space_access;
pub mod space_hierarchy;
pub mod space_join;
pub mod space_order;
mod spaces;
pub mod state_text;
pub mod stickers;
mod sync_state;
pub mod threads;
pub mod timeline;
mod trust;
mod update;
pub mod user_directory;
pub mod user_pack;
mod verification_requests;
mod video_still;
pub mod visible_text;
pub mod voice;
mod voice_room;
pub mod window_state;

pub use accounts::ConnectionProfile;
pub use child_order::SpaceMove;
pub use contact_info::ThirdPartyId;
pub use create_options::{CreateOptions, RoomAccess, RoomVersions};
pub use create_space::{CreateSpaceRequest, check_space_request};
#[cfg(feature = "test-control")]
pub use diddy_call::meter;
#[cfg(feature = "livekit")]
pub use diddy_call::phone_camera::*;
pub use diddy_call::reactions::REACTIONS as CALL_REACTIONS;
pub use diddy_call::video::{I420, Planar, i420_to_bgra};
pub use diddy_call::{
    AudioDevices, CallAudio, CallBlock, CallEndReason, CallEvent, CallFailure, CallNotice,
    CallParticipant, CallSessionView, CallStatus, ClipAudio, Drawn, FrameSlot, KeyProblem,
    MediaDevice, MicProblem, ShareSource, SystemSoundState, VideoFrame, VideoSource, VideoStream,
    VoiceSettings,
};
pub use diddy_call::{CAMERA_CAPTURE_AVAILABLE, system_audio_supported};
pub use directory::{DirectoryPage, DirectoryQuery, DirectoryRoomType, PublicRoom};
pub use encryption::{
    BackupStatus, CancelKind, CrossSigningStatus, DeviceVerification, EmojiEntry, EncryptionStatus,
    LogoutCheck, PasswordRequired, QrImage, RecoveryStatus, ResetEnd, ResetStep, VerificationFlow,
    VerificationStage, format_recovery_key, is_password_required, looks_like_recovery_key,
};
pub use encryption_service::SetupRecovery;
pub use events::{
    CoreEvent, ReadMark, ReadThread, RoomSummary, SessionState, SpaceSummary, SyncState,
    UserPresence,
};
pub use inbox::{InboxNotification, NotificationFeed, PreviewText, Who};
pub use incoming_call::{IncomingCall, IncomingCallKind};
pub use invite_details::InviteDetails;
pub use key_export::KEY_EXPORT_FILE_NAME;
pub use latest_message::LatestMessage;
pub use link_preview::{
    LinkCard, LinkPreview, PreviewImage, SocialPost, SocialPostContent, SocialPostMedia,
};
pub use matrix_id::leading_matrix_id;
pub use matrix_link::{MatrixLink, RoomLink, is_matrix_link, parse_matrix_link};
pub use media_message::{
    AttachmentRequest, AttachmentSource, Caption, FetchFormat, MediaContent, MediaKind,
    MediaPreview, MediaSourceRef, Spoiler, UploadProgress, check_upload_size, default_download_dir,
    format_size, image_blurhash, kind_for_mime, kind_label, media_summary,
};
pub use member_moderation::{
    MemberModeration, MemberNotice, MemberStanding, Moderator, PowerChange,
};
pub use membership::{
    AskFirst, CreatedRoom, InviteKind, InviteSummary, LeaveWarning, LeftRoomSummary, MemberRole,
    MemberSort, MemberSummary, Membership, NewRoom, RoomMembers, alias_local_part,
};
pub use message_actions::{
    MessageRelations, ReactionGroup, ReplyPreview, ReplyState, RoomPermissions, ThreadReply,
    ThreadSummary, can_delete_message, is_pinned, quote_snippet, quote_text, strip_reply_fallback,
};
pub use message_preview::MessagePreview;
pub use notify_modes::{NotifyMode, NotifyModes, NotifyTarget};
pub use oauth::{LoginOptions, SsoProvider};
pub use onboarding::Onboarding;
pub use outgoing::{
    MAX_CONTENT_BYTES, Mention, Outgoing, ROOM_MENTION, TextKind, link_mentions, mention_spans,
    too_long,
};
pub use password_reset::{PasswordResetStart, check_new_password, normalize_reset_email};
pub use paths::AppPaths;
pub use planned::DeviceInfo;
pub use polls::{PollAnswer, PollContent, PollDraft, PollTally};
pub use presence::{Presence, PresenceSettings};
pub use private_reply::{PrivateQuote, shown_quote, take_quote, with_quote};
pub use profile::{
    AvatarUpdate, Badge, DiddyProfile, ImageUpload, Link, OwnProfile, ProfileStatus, ProfileUpdate,
    UserProfile,
};
pub use retention::Retention;
pub use room_access::{ComposerAccess, ComposerSlot, Tombstone, composer_slot};
pub use room_address::{
    AddressChange, AddressError, PublishedAddresses, RoomAddress, local_address, parse_room_address,
};
pub use room_intro::RoomIntroInfo;
pub use room_media::{RoomMediaItem, RoomMediaKind, RoomMediaPage, media_of_kind, merge_media};
pub use room_notifications::{
    NotificationDefaults, NotificationLevel, RoomKind, normalize_keyword,
};
pub use room_permissions::{
    NewRole, PendingPermissions, Permission, PermissionGroup, PermissionItem, ROLE_COLORS, Role,
    RoleRemoval, RoomRoles, check_edited_role, check_new_role, permission_groups,
};
pub use room_settings::{
    HistorySetting, JoinRuleSetting, RoomChange, RoomSetting, RoomSettings, RoomSettingsWatch,
    SettingsAccess,
};
pub use saved_messages::SavedMessage;
pub use scheduled::{
    Delivery, Route, RouteChoice, RouteReason, ScheduledDraft, ScheduledReply, ScheduledRow,
};
pub use search::{HistoryPage, MessageSearchQuery, SearchHit, SearchOrder, SearchResults};
pub use send_refused::Refused;
pub use senders::{PowerTag, RoomSenders};
pub use server_words::server_words;
pub use service::{
    BackgroundAccount, CacheSizes, Core, CoreFuture, EmailField, LoginRequest, OAuthAuthorization,
    OAuthLoginRequest, PAGINATION_BATCH, RedactReport, RegistrationAction, RegistrationCommand,
    RegistrationForm, RegistrationPolicy, RegistrationProgress, RegistrationRequest,
    RegistrationStep, RegistrationVerification, RoomAvatar, RoomMessages, RoomPerson, RoutePreview,
    ScheduleOutcome, ScheduleRequest, SsoAuthorization, SsoLoginRequest, SwitchedAccount,
    UsernameAvailability, email_problem, normalize_registration_username, rooms_to_prepare,
};
pub use service::{DeviceAccountAction, device_account_url};
pub use space_access::{AllowedMembers, JoinRuleSupport};
pub use space_hierarchy::{ChildEntry, SpaceChild, SpaceChildren};
pub use space_join::{JoinAll, JoinOutcome};
pub use stickers::{StickerInfo, StickerPack, StickerRef};
pub use threads::{
    RoomThreads, ThreadListEntry, ThreadListState, ThreadUnread, ThreadsUnread, total_unread,
};
pub use timeline::{
    EventCategory, EventContent, EventItem, ItemKind, MessageCard, MessageStyle, SendState,
    TimelineDiff, TimelineFilter, TimelineItem, TimelineUpdate, Undecryptable, UserRef,
};
pub use trust::{EncryptionPlaces, TrustReason, TrustSeverity, TrustWarning, warning_at};
pub use update::{
    DEFAULT_REPOSITORY as DEFAULT_UPDATE_REPOSITORY, UpdateAsset, UpdateChannel, UpdateOutcome,
    effective_repository as effective_update_repository, is_nightly_version,
    is_skipped as is_skipped_update, is_valid_repository as is_valid_update_repository,
};
pub use user_directory::UserSuggestion;
pub use verification_requests::VerificationId;
pub use video_still::{video_picture, video_poster};
pub use voice::{
    VOICE_MAX_MS, VOICE_MIN_MS, VoiceClip, VoiceDetails, WAVEFORM_BINS, waveform_from_levels,
};

/// The name shown in the user's device list on the homeserver, unless the app changes it.
static DEVICE_DISPLAY_NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Names this app's devices in lists on the homeserver: "Diddy iOS" on a phone, "Diddy Web"
/// in a browser, "Diddy Desktop" on every other system unless it is set before signing in.
pub fn set_device_display_name(name: &'static str) {
    let _ = DEVICE_DISPLAY_NAME.set(name);
}

/// The name shown in the user's device list on the homeserver.
pub fn device_display_name() -> &'static str {
    DEVICE_DISPLAY_NAME
        .get()
        .copied()
        .unwrap_or("Diddy Desktop")
}

#[cfg(target_family = "wasm")]
pub mod browser_storage;
pub mod chosen_files;
mod tasks;
