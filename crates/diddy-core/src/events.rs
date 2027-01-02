use crate::companion::CompanionView;
use crate::latest_message::LatestMessage;
use crate::membership::{InviteSummary, LeftRoomSummary, RoomMembers};
use crate::room_notifications::{NotificationDefaults, NotificationLevel};
use crate::threads::RoomThreads;
use crate::timeline::TimelineUpdate;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    LoggedOut,
    Restoring,
    LoggedIn { user_id: String, device_id: String },
}

/// What shows that the user has seen messages of a room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadMark {
    /// A read receipt of their own.
    Receipt {
        event_id: String,
        thread: ReadThread,
        /// When it was sent, if the server says.
        ts_ms: Option<u64>,
    },
    /// A message they wrote.
    Reply {
        /// The thread it is in; `None` for the main timeline.
        thread_root: Option<String>,
        ts_ms: u64,
    },
}

/// The part of a room a read receipt is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadThread {
    /// An unthreaded receipt: everything up to its event.
    All,
    Main,
    /// The thread with this root.
    Thread(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncState {
    Idle,
    Running,
    /// The server is unreachable; the sync service retries on its own.
    Offline,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RoomSummary {
    pub id: String,
    pub name: String,
    /// A direct chat: listed in `m.direct` with at most two people in it
    /// (see [`crate::direct::is_direct_chat`]).
    pub is_direct: bool,
    pub unread_notifications: u64,
    pub unread_highlights: u64,
    /// Server-provided ordering key, higher is more recent.
    pub recency: Option<u64>,
    /// Spaces that list this room as a child, sorted by id. Empty for rooms
    /// outside any joined space.
    pub parent_space_ids: Vec<String>,
    /// The other person in a direct chat.
    pub dm_user_id: Option<String>,
    /// Their profile name in this room, if they have set one.
    pub dm_display_name: Option<String>,
    /// Partner avatar from the local membership, available before profile sync.
    pub dm_avatar_url: Option<String>,
    /// MXC URI for the room avatar, when set.
    pub avatar_url: Option<String>,
    /// The room's own notification setting.
    pub notification_level: NotificationLevel,
    /// The room topic, when set.
    pub topic: Option<String>,
    /// Joined members.
    pub member_count: u64,
    /// End-to-end encrypted (shown as a lock on the room icon).
    pub is_encrypted: bool,
    /// Anyone can join (shown as a globe on the room icon).
    pub is_public: bool,
    /// A room made for calls (`org.matrix.msc3417.call`), shown with a
    /// speaker instead of a hash.
    pub is_call_room: bool,
    /// Tagged `m.favourite`, so it shows under "Favourites" in Home.
    pub is_favourite: bool,
    /// A direct chat the user closed ("Close DM", #501) that has had no new
    /// activity since: it stays joined but is left out of the room list.
    pub is_closed: bool,
    /// The room was replaced by another one, which the user has joined: like a
    /// closed chat it is left out of the room list, the new room leads to it.
    pub is_replaced: bool,
    /// The last message, if one is known.
    pub latest: Option<Box<LatestMessage>>,
    /// The room's main address, `#name:example.org`.
    pub alias: Option<String>,
}

impl RoomSummary {
    /// Use the local picture until Matrix answers, including an explicit removal.
    pub fn partner_avatar<'a>(
        &'a self,
        profile: Option<&'a crate::profile::UserProfile>,
    ) -> Option<&'a str> {
        if !self.is_direct {
            return None;
        }
        match profile {
            Some(profile) if profile.matrix_loaded => profile.avatar_url.as_deref(),
            _ => self.dm_avatar_url.as_deref(),
        }
        .filter(|uri| !uri.is_empty())
    }

    /// What to show in lists: the partner's name for direct chats.
    pub fn title(&self) -> &str {
        self.dm_display_name.as_deref().unwrap_or(&self.name)
    }

    /// Whether the room list and its counts have the room.
    pub fn is_listed(&self) -> bool {
        !self.is_closed && !self.is_replaced
    }

    pub fn is_muted(&self) -> bool {
        self.notification_level == NotificationLevel::Mute
    }

    /// Whether a mention names the room by `id_or_alias`.
    pub fn goes_by(&self, id_or_alias: &str) -> bool {
        self.id == id_or_alias || self.alias.as_deref() == Some(id_or_alias)
    }
}

/// A joined space. Spaces never appear in [`CoreEvent::Rooms`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceSummary {
    pub id: String,
    pub name: String,
    /// MXC URI of the space avatar, when set.
    pub avatar_url: Option<String>,
    /// The topic, when set.
    pub topic: Option<String>,
    /// Joined spaces that list this one. Empty for top-level spaces. Edges that
    /// would form a cycle are already removed.
    pub parent_ids: Vec<String>,
    /// Ids of child rooms and sub-spaces in display order. Only joined ones.
    pub children: Vec<String>,
}

use crate::encryption::{EncryptionStatus, VerificationFlow};

/// A presence update received from another Matrix user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPresence {
    pub user_id: String,
    pub state: Presence,
    pub status_msg: Option<String>,
    pub last_active_ago: Option<u64>,
}

#[derive(Clone, Debug)]
pub enum CoreEvent {
    Session(SessionState),
    Sync(SyncState),
    /// The complete, sorted list of joined rooms, without spaces.
    Rooms(Vec<RoomSummary>),
    /// The sync has told of every room, so what the last [`CoreEvent::Rooms`] and
    /// [`CoreEvent::Spaces`] lack is not there. Once per session: on empty caches, as after
    /// signing in or clearing them, the lists before it grow a batch at a time.
    RoomsListed,
    /// All joined spaces, sorted by name. Sent right before the matching
    /// [`CoreEvent::Rooms`].
    Spaces(Vec<SpaceSummary>),
    /// The homeserver rejected the access token; the user must log in again.
    SessionExpired,
    /// The phone that is camera and microphone of our call (#90), or `None`
    /// when there is none (any more).
    Companion(Option<CompanionView>),
    /// This device as camera and microphone of the user's computer.
    PhoneRole(crate::companion_phone::PhoneRoleView),
    /// The phone's camera could not follow a request from its computer.
    PhoneCameraFailed(String, crate::CallFailure),
    /// End-to-end encryption state of this session changed.
    Encryption(EncryptionStatus),
    /// The user signed in on another device, or one of theirs was verified.
    OwnDevicesChanged,
    /// A verification flow started or advanced; replaces the flow with the same id.
    Verification(VerificationFlow),
    /// A live message that matched the user's Matrix push rules.
    Notification {
        room_id: String,
        /// Empty for a notice of Diddy's own, which is about no message.
        event_id: String,
        /// The thread the message is in; `None` for the main timeline.
        thread_root: Option<String>,
        /// When the message was sent, milliseconds since the epoch.
        sent_ts_ms: u64,
        title: String,
        body: String,
        is_highlight: bool,
        /// The push rules ask for a sound.
        with_sound: bool,
    },
    /// The user has seen messages of a room, here or on another device.
    Seen {
        room_id: String,
        mark: ReadMark,
    },
    UpdateAvailable {
        version: String,
        notes_url: String,
        /// Absent when the user should install through their package manager or the release page.
        asset: Option<crate::UpdateAsset>,
    },
    /// The user's own chosen presence and status message.
    OwnPresence(crate::presence::PresenceSettings),
    /// Presence changed for a user in the current sync stream.
    Presence(UserPresence),
    /// Items of an open room's timeline changed. Only sent for rooms the UI
    /// opened with `Core::open_room`.
    Timeline {
        room_id: String,
        update: TimelineUpdate,
    },
    /// The names, colours and bot badges for the open timeline.
    RoomSenders {
        room_id: String,
        senders: crate::RoomSenders,
    },
    /// The ids of the pinned messages of an open room, oldest pin first. Sent
    /// after `Core::open_room` and whenever they change, by whomever.
    Pins {
        room_id: String,
        ids: Vec<String>,
    },
    /// Display names of the other users currently typing in an open room.
    Typing {
        room_id: String,
        users: Vec<String>,
        /// Their IDs, in the same order.
        user_ids: Vec<String>,
    },
    /// Whether someone other than us is typing in a joined room, open or
    /// not (the room list's typing badge). Sent on every typing update.
    RoomTyping {
        room_id: String,
        typing: bool,
    },
    /// Group-call state: who is in a room's call, and our own call.
    Call(diddy_call::CallEvent),
    /// Someone is calling us, or started a call in one of our rooms. Replaces
    /// an earlier one for the same room.
    IncomingCall(crate::IncomingCall),
    /// The room's incoming call is over: answered, declined, dismissed,
    /// lapsed or hung up.
    IncomingCallEnded {
        room_id: String,
    },
    /// Items of the open thread's timeline changed. Only sent after
    /// `Core::open_thread`, for that thread.
    Thread {
        room_id: String,
        root_event_id: String,
        update: TimelineUpdate,
    },
    /// All rooms and spaces the user is invited to, most recent first. Sent
    /// before the matching [`CoreEvent::Rooms`].
    Invites(Vec<InviteSummary>),
    /// Rooms the user left or was banned from and has not forgotten, by name.
    /// Sent before the matching [`CoreEvent::Rooms`].
    LeftRooms(Vec<LeftRoomSummary>),
    /// Member profiles or room notification rights may have changed.
    /// None means the sync receiver missed updates for unknown rooms.
    MentionDataChanged(Option<Vec<String>>),
    /// The members of the room opened with `Core::open_members`, or why they
    /// could not be loaded.
    Members {
        room_id: String,
        result: Result<std::sync::Arc<RoomMembers>, String>,
    },
    /// The account-wide notification rules, sent after signing in and whenever
    /// they change.
    NotificationDefaults(NotificationDefaults),
    /// The settings of a room watched with `Core::watch_room_settings`.
    RoomSettings(crate::room_settings::RoomSettings),
    /// Sync brought an `m.space.child` event: a room was added to the space
    /// `space_id`, removed from it or moved. Drives "Auto-Join Rooms".
    SpaceChildChanged {
        space_id: String,
    },
    /// `Core::profile_sharing` is known or has changed, here or on another
    /// device.
    ProfileSharingChanged,
    /// The threads of an open room: which are unread, and the thread list.
    /// Sent after `Core::open_room` and whenever it changes.
    RoomThreads {
        room_id: String,
        threads: RoomThreads,
    },
    /// The order of the space rail and its folders (`in.cinny.spaces`), as
    /// stored; sent after signing in and whenever it changes.
    SpaceOrder(Vec<crate::space_order::RailItem>),
    /// The homeserver did not accept something of ours that shows no failure
    /// in the timeline; it is undone there.
    Refused {
        what: crate::Refused,
        /// Why, in words.
        reason: String,
    },
    /// Sync brought a new list of the soundboard's sounds
    /// (`app.diddy.soundboard`).
    SoundboardChanged,
    /// What [`crate::Core::sticker_packs`] says may be something else now.
    StickerPacksChanged,
    /// Sync brought new shared settings (`app.diddy.settings`).
    SyncedSettingsChanged,
    /// A user's profile was loaded or changed (name, avatar, Diddy extras,
    /// badges). Sent in answer to `Core::request_profile`.
    Profile {
        /// Matrix picture and name only. Never replace a complete profile with this.
        preview: bool,
        user_id: String,
        profile: std::sync::Arc<crate::profile::UserProfile>,
    },
}
use crate::presence::Presence;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_room_is_known_by_its_id_and_its_address() {
        let room = RoomSummary {
            id: "!lounge:example.org".into(),
            alias: Some("#lounge:example.org".into()),
            ..RoomSummary::default()
        };
        assert!(room.goes_by("!lounge:example.org"));
        assert!(room.goes_by("#lounge:example.org"));
        assert!(!room.goes_by("#garden:example.org"));
        assert!(!RoomSummary::default().goes_by("#lounge:example.org"));
    }
}
