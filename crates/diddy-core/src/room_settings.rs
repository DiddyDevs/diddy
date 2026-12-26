//! The settings of one room: the plain-data snapshot behind the settings
//! dialog, who may change what, and the changes themselves.

mod developer;
pub use developer::EditableState;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use web_time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use diddy_i18n::t;
use matrix_sdk::deserialized_responses::{
    RawAnySyncOrStrippedState, SyncOrStrippedState, TimelineEvent,
};
use matrix_sdk::ruma::{
    OwnedRoomId, RoomId, UInt, UserId,
    api::client::{room::Visibility, state::get_state_event_for_key},
    api::error::ErrorKind,
    events::{
        StateEventType, SyncStateEvent,
        room::{
            avatar::ImageInfo,
            history_visibility::HistoryVisibility,
            join_rules::JoinRule,
            power_levels::{RoomPowerLevels, RoomPowerLevelsEventContent, UserPowerLevel},
        },
        space::parent::SpaceParentEventContent,
    },
};
use matrix_sdk::sync::{RoomUpdate, State};
use matrix_sdk::{Client, Room, RoomState};
use serde_json::Value;
use tokio::sync::{broadcast::error::RecvError, watch};
use tracing::warn;

use crate::call_permissions::{
    apply_level_changes, call_level_changes, everybody_may_call, level_missing_for,
};
use crate::chosen_files;
use crate::events::CoreEvent;
use crate::media_message::{check_upload_size, guess_mime};
use crate::retention::{RETENTION_EVENT, Retention};
use crate::room_access::Tombstone;
use crate::room_address::{AddressChange, PublishedAddresses, change_published};
use crate::room_permissions::{
    NewRole, Permission, RoomRoles, with_permissions, with_role, without_role,
};
use crate::senders::{POWER_LEVEL_TAGS_EVENT, creators};
use crate::service::{Core, CoreFuture, may_change_retention};
use crate::space_access::{AllowedMembers, JoinRuleSupport, let_space_members_in};

const POWER_LEVELS_EVENT: &str = "m.room.power_levels";
const JOIN_RULES_EVENT: &str = "m.room.join_rules";

/// Something about a room that needs permission to change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomSetting {
    Name,
    Topic,
    Avatar,
    CanonicalAlias,
    Encryption,
    JoinRule,
    HistoryVisibility,
    /// Whether everybody may start and join calls, part of the power levels.
    Calls,
    /// Whether the server's public room directory lists the room.
    Directory,
    /// The power levels themselves.
    Permissions,
    /// The names and colours of the power levels.
    Roles,
    /// Replacing the room by a new one of another version: a tombstone.
    Upgrade,
    /// How long messages are kept, `m.room.retention`.
    Retention,
}

impl RoomSetting {
    pub const ALL: [Self; 13] = [
        Self::Name,
        Self::Topic,
        Self::Avatar,
        Self::CanonicalAlias,
        Self::Encryption,
        Self::JoinRule,
        Self::HistoryVisibility,
        Self::Calls,
        Self::Directory,
        Self::Permissions,
        Self::Roles,
        Self::Upgrade,
        Self::Retention,
    ];

    fn state_event(self) -> StateEventType {
        match self {
            Self::Name => StateEventType::RoomName,
            Self::Topic => StateEventType::RoomTopic,
            Self::Avatar => StateEventType::RoomAvatar,
            Self::CanonicalAlias | Self::Directory => StateEventType::RoomCanonicalAlias,
            Self::Encryption => StateEventType::RoomEncryption,
            Self::JoinRule => StateEventType::RoomJoinRules,
            Self::HistoryVisibility => StateEventType::RoomHistoryVisibility,
            Self::Calls | Self::Permissions => StateEventType::RoomPowerLevels,
            Self::Roles => StateEventType::from(POWER_LEVEL_TAGS_EVENT),
            Self::Upgrade => StateEventType::RoomTombstone,
            // The SDK's name for it; power levels are looked up by either.
            Self::Retention => StateEventType::from(RETENTION_EVENT),
        }
    }

    /// Why somebody below `level` may not change it.
    fn needs_level(self, level: i64) -> String {
        match self {
            Self::Name => t!(
                "You need power level {{level}} to change the name.",
                level = level
            ),
            Self::Topic => t!(
                "You need power level {{level}} to change the topic.",
                level = level
            ),
            Self::Avatar => t!(
                "You need power level {{level}} to change the avatar.",
                level = level
            ),
            Self::CanonicalAlias => t!(
                "You need power level {{level}} to change the address.",
                level = level
            ),
            Self::Encryption => t!(
                "You need power level {{level}} to enable encryption.",
                level = level
            ),
            Self::JoinRule => t!(
                "You need power level {{level}} to change who can join.",
                level = level
            ),
            Self::HistoryVisibility => t!(
                "You need power level {{level}} to change who can read the history.",
                level = level
            ),
            Self::Calls => t!(
                "You need power level {{level}} to change who can call.",
                level = level
            ),
            Self::Directory => t!(
                "You need power level {{level}} to change the directory listing.",
                level = level
            ),
            Self::Permissions => t!(
                "You need power level {{level}} to change permissions.",
                level = level
            ),
            Self::Roles => t!(
                "You need power level {{level}} to edit power levels.",
                level = level
            ),
            Self::Upgrade => t!(
                "You need power level {{level}} to upgrade the room.",
                level = level
            ),
            Self::Retention => t!(
                "You need power level {{level}} to change how long messages are kept.",
                level = level
            ),
        }
    }
}

/// Which settings the signed-in user may not change, and why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsAccess {
    denied: Vec<(RoomSetting, String)>,
}

impl SettingsAccess {
    /// Why `setting` is read-only; `None` if it may be changed.
    pub fn denial(&self, setting: RoomSetting) -> Option<&str> {
        self.denied
            .iter()
            .find(|(denied, _)| *denied == setting)
            .map(|(_, reason)| reason.as_str())
    }
}

/// The power level `user` lacks for `setting`, if they may not change it.
fn missing_level(levels: &RoomPowerLevels, user: &UserId, setting: RoomSetting) -> Option<i64> {
    if !levels.user_can_send_state(user, setting.state_event()) {
        return Some(levels.for_state(setting.state_event()).into());
    }
    // Entries above our own level cannot be touched either.
    if setting == RoomSetting::Calls {
        let changes = call_level_changes(levels, !everybody_may_call(levels));
        return level_missing_for(levels, user, &changes).map(i64::from);
    }
    None
}

fn settings_access(levels: &RoomPowerLevels, user: &UserId) -> SettingsAccess {
    let denied = RoomSetting::ALL
        .into_iter()
        .filter_map(|setting| Some((setting, missing_level(levels, user, setting)?)))
        .map(|(setting, required)| {
            let mut reason = setting.needs_level(required);
            if let UserPowerLevel::Int(level) = levels.for_user(user) {
                // Our own level continues the sentence.
                reason = t!(
                    "{{refusal}}; yours is {{level}}.",
                    refusal = reason.trim_end_matches('.'),
                    level = i64::from(level)
                );
            }
            (setting, reason)
        })
        .collect();
    SettingsAccess { denied }
}

/// Who may join a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinRuleSetting {
    Invite,
    /// Anyone may ask to be invited.
    Knock,
    Public,
    /// Members of certain spaces.
    Restricted,
    /// Members of certain spaces, and anyone else may ask to be invited.
    KnockRestricted,
    /// A rule this client does not know.
    Other,
}

impl JoinRuleSetting {
    fn from_sdk(rule: Option<&JoinRule>) -> Self {
        match rule {
            // The specification's default.
            None | Some(JoinRule::Invite) => Self::Invite,
            Some(JoinRule::Knock) => Self::Knock,
            Some(JoinRule::Public) => Self::Public,
            Some(JoinRule::Restricted(_)) => Self::Restricted,
            Some(JoinRule::KnockRestricted(_)) => Self::KnockRestricted,
            Some(_) => Self::Other,
        }
    }

    /// The rules that are nothing but a name. Who the others let in is part
    /// of them, see [`set_join_rule`].
    fn to_sdk(self) -> Result<JoinRule> {
        Ok(match self {
            Self::Invite => JoinRule::Invite,
            Self::Knock => JoinRule::Knock,
            Self::Public => JoinRule::Public,
            Self::Restricted | Self::KnockRestricted | Self::Other => {
                bail!(diddy_i18n::t!("That rule cannot be set here."))
            }
        })
    }

    /// Whether members of certain spaces get in.
    pub fn lets_space_members_in(self) -> bool {
        matches!(self, Self::Restricted | Self::KnockRestricted)
    }
}

/// Only a room that strangers can join, or ask to join, belongs in the
/// public directory.
fn can_list_in_directory(rule: Option<&JoinRule>) -> bool {
    matches!(
        rule,
        Some(JoinRule::Public | JoinRule::Knock | JoinRule::KnockRestricted(_))
    )
}

fn visibility_for(listed: bool) -> Visibility {
    if listed {
        Visibility::Public
    } else {
        Visibility::Private
    }
}

/// Which messages newcomers can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistorySetting {
    /// Everything, including from before they joined.
    Shared,
    /// From their invitation on.
    Invited,
    /// From the moment they join.
    Joined,
    /// Everything, even without joining.
    WorldReadable,
    /// A value this client does not know.
    Other,
}

impl HistorySetting {
    fn from_sdk(visibility: &HistoryVisibility) -> Self {
        match visibility {
            HistoryVisibility::Shared => Self::Shared,
            HistoryVisibility::Invited => Self::Invited,
            HistoryVisibility::Joined => Self::Joined,
            HistoryVisibility::WorldReadable => Self::WorldReadable,
            _ => Self::Other,
        }
    }

    fn to_sdk(self) -> Result<HistoryVisibility> {
        Ok(match self {
            Self::Shared => HistoryVisibility::Shared,
            Self::Invited => HistoryVisibility::Invited,
            Self::Joined => HistoryVisibility::Joined,
            Self::WorldReadable => HistoryVisibility::WorldReadable,
            Self::Other => bail!(diddy_i18n::t!("That setting cannot be chosen here.")),
        })
    }
}

/// Everything the settings dialog shows about a room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomSettings {
    pub room_id: String,
    /// Whether this is a space, whose settings leave out what only a room
    /// has.
    pub is_space: bool,
    /// What the room is called, also when it has no name of its own.
    pub display_name: String,
    /// The room's own name; empty if it has none.
    pub name: String,
    pub topic: String,
    /// MXC URI of the avatar, when set.
    pub avatar_url: Option<String>,
    /// The published addresses, `#name:server`.
    pub addresses: PublishedAddresses,
    /// `None` if the server has not told us.
    pub encrypted: Option<bool>,
    pub join_rule: JoinRuleSetting,
    /// Whom the join rule names, if it lets the members of spaces in.
    pub allowed: AllowedMembers,
    /// The join rules that the room's version knows.
    pub join_support: JoinRuleSupport,
    /// The spaces the room says it belongs to, whether they list it or not.
    pub declared_parents: Vec<String>,
    /// Whether the join rule lets the room be published in the directory.
    pub listable: bool,
    pub history: HistorySetting,
    /// Whether members without any special level can start and join calls.
    pub everybody_may_call: bool,
    /// The power levels and their names, for the "Permissions" page.
    /// Boxed to keep the events that carry the settings small.
    pub roles: Box<RoomRoles>,
    pub access: SettingsAccess,
    /// The room's version, e.g. `10`; `None` if the server has not told us.
    pub room_version: Option<String>,
    /// Set once the room was upgraded: what replaced it.
    pub tombstone: Option<Tombstone>,
    /// How long messages are kept; `None` if it could not be read.
    pub retention: Option<Retention>,
}

/// One change made in the dialog.
#[derive(Clone, Debug)]
pub enum RoomChange {
    /// An empty name removes it.
    Name(String),
    Topic(String),
    /// A picture on disk to upload.
    Avatar(PathBuf),
    RemoveAvatar,
    /// Which addresses are published, and which of them is the main one.
    Addresses(AddressChange),
    /// Cannot be undone.
    EnableEncryption,
    /// `spaces` are the ones whose members may join, for a rule that lets
    /// them in and a room that names none yet.
    JoinRule {
        rule: JoinRuleSetting,
        spaces: Vec<String>,
    },
    History(HistorySetting),
    /// Let everybody call, or go back to the room's defaults.
    EverybodyMayCall(bool),
    /// List the room in the server's public directory, or take it out.
    Directory(bool),
    /// New levels for some permissions, written in one go.
    Permissions(Vec<(Permission, i64)>),
    /// Names a power level, or gives it another name.
    SaveRole(NewRole),
    /// Takes the name of a power level away.
    RemoveRole(i64),
    /// Keep messages for this many milliseconds, or without a limit.
    Retention(Option<u64>),
}

impl RoomChange {
    pub fn setting(&self) -> RoomSetting {
        match self {
            Self::Name(_) => RoomSetting::Name,
            Self::Topic(_) => RoomSetting::Topic,
            Self::Avatar(_) | Self::RemoveAvatar => RoomSetting::Avatar,
            Self::Addresses(_) => RoomSetting::CanonicalAlias,
            Self::EnableEncryption => RoomSetting::Encryption,
            Self::JoinRule { .. } => RoomSetting::JoinRule,
            Self::History(_) => RoomSetting::HistoryVisibility,
            Self::EverybodyMayCall(_) => RoomSetting::Calls,
            Self::Directory(_) => RoomSetting::Directory,
            Self::Permissions(_) => RoomSetting::Permissions,
            Self::SaveRole(_) | Self::RemoveRole(_) => RoomSetting::Roles,
            Self::Retention(_) => RoomSetting::Retention,
        }
    }
}

struct Avatar {
    mime: mime::Mime,
    bytes: Vec<u8>,
    info: ImageInfo,
}

fn read_avatar(path: &Path, max_size: Option<u64>) -> Result<Avatar> {
    let unreadable = || format!("could not read {}", path.display());
    // Checked before reading, so a huge file is never loaded into memory.
    let size = chosen_files::metadata(path).with_context(unreadable)?.len;
    check_upload_size(size, max_size)?;
    let bytes = chosen_files::read(path).with_context(unreadable)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let mime: mime::Mime = guess_mime(name, &bytes).parse()?;
    let dimensions = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok());
    let Some((width, height)) = dimensions else {
        bail!(diddy_i18n::t!("Choose a PNG, JPEG, GIF or WebP picture."));
    };
    let mut info = ImageInfo::new();
    info.width = Some(UInt::from(width));
    info.height = Some(UInt::from(height));
    info.size = UInt::new(bytes.len() as u64);
    Ok(Avatar { mime, bytes, info })
}

/// The content of a state event with an empty key as the store has it;
/// `Null` if there is none.
async fn state_content(room: &Room, event_type: &str) -> Value {
    let event = room
        .get_state_event(StateEventType::from(event_type), "")
        .await
        .ok()
        .flatten();
    let mut event: Value = match event {
        Some(RawAnySyncOrStrippedState::Sync(raw)) => {
            raw.deserialize_as_unchecked().unwrap_or_default()
        }
        Some(RawAnySyncOrStrippedState::Stripped(raw)) => {
            raw.deserialize_as_unchecked().unwrap_or_default()
        }
        None => Value::Null,
    };
    event["content"].take()
}

/// The same, asked from the server, so a change that has not synced yet is
/// not overwritten.
pub(crate) async fn server_content(
    client: &Client,
    room: &Room,
    event_type: &str,
) -> Result<Value> {
    let request = get_state_event_for_key::v3::Request::new(
        room.room_id().to_owned(),
        StateEventType::from(event_type),
        String::new(),
    );
    match client.send(request).await {
        Ok(response) => {
            let content = response.into_content();
            Ok(serde_json::from_str(content.json().get())?)
        }
        Err(err) if err.client_api_error_kind() == Some(&ErrorKind::NotFound) => Ok(Value::Null),
        Err(err) => Err(crate::tasks::error(err)),
    }
}

/// The creators who are above every power level (room version 12 on).
pub(crate) async fn founders(room: &Room) -> Vec<String> {
    let create = room
        .get_state_event(StateEventType::RoomCreate, "")
        .await
        .ok()
        .flatten();
    let create: Value = match create {
        Some(RawAnySyncOrStrippedState::Sync(raw)) => {
            raw.deserialize_as_unchecked().unwrap_or_default()
        }
        Some(RawAnySyncOrStrippedState::Stripped(raw)) => {
            raw.deserialize_as_unchecked().unwrap_or_default()
        }
        None => Value::Null,
    };
    let mut founders: Vec<String> = creators(&create).into_iter().collect();
    founders.sort();
    founders
}

/// A one-off local snapshot for callers like autocomplete, which should
/// not need to ask the server about role colours.
pub(crate) async fn local_role_tags(room: &Room) -> Value {
    state_content(room, POWER_LEVEL_TAGS_EVENT).await
}

/// How long a room's fetched role tags stay fresh across room switches when no
/// sync update touches them.
const ROLE_TAGS_TTL: Duration = Duration::from_secs(5 * 60);
const ROLE_TAGS_CACHE_LIMIT: usize = 128;

/// Per-session cache of fetched `in.cinny.room.power_level_tags` state so
/// switching back and forth between rooms does not fire an HTTP request on
/// every switch.
#[derive(Clone, Default)]
pub(crate) struct RoleTagCache {
    entries: Arc<StdMutex<HashMap<OwnedRoomId, (Instant, Value)>>>,
}

impl RoleTagCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<OwnedRoomId, (Instant, Value)>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn fresh(&self, room_id: &RoomId, now: Instant) -> Option<Value> {
        let map = self.lock();
        let (stored_at, value) = map.get(room_id)?;
        (now.saturating_duration_since(*stored_at) < ROLE_TAGS_TTL).then(|| value.clone())
    }

    pub(crate) fn insert(&self, room_id: OwnedRoomId, content: Value, now: Instant) {
        let mut map = self.lock();
        if map.len() >= ROLE_TAGS_CACHE_LIMIT
            && !map.contains_key(&room_id)
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (stored_at, _))| *stored_at)
                .map(|(id, _)| id.clone())
        {
            map.remove(&oldest);
        }
        map.insert(room_id, (now, content));
    }

    pub(crate) fn invalidate(&self, room_id: &RoomId) {
        self.lock().remove(room_id);
    }

    pub(crate) fn clear(&self) {
        self.lock().clear();
    }
}

/// For a one-off member list outside the live panel.
pub(crate) async fn role_tags(cache: &RoleTagCache, room: &Room) -> Value {
    if let Some(cached) = cache.fresh(room.room_id(), Instant::now()) {
        return cached;
    }
    match server_content(&room.client(), room, POWER_LEVEL_TAGS_EVENT).await {
        Ok(content) => {
            cache.insert(room.room_id().to_owned(), content.clone(), Instant::now());
            content
        }
        Err(_) => local_role_tags(room).await,
    }
}

/// Sliding sync does not request custom roles in required_state and the SDK
/// does not store them from the timeline. Show the cached or local version
/// immediately, then refresh from the server when uncached or whenever sync
/// brings a new version or a gap. Dropping the receiver also cancels an
/// outstanding request.
pub(crate) async fn watch_role_tags(cache: &RoleTagCache, room: &Room) -> watch::Receiver<Value> {
    let client = room.client();
    let mut updates = client.subscribe_to_room_updates(room.room_id());
    let (initial, mut current) = match cache.fresh(room.room_id(), Instant::now()) {
        Some(cached) => (cached, true),
        None => (local_role_tags(room).await, false),
    };
    let (tx, rx) = watch::channel(initial);
    let room = room.clone();
    let cache = cache.clone();
    crate::tasks::spawn(async move {
        let refresh = async {
            loop {
                if !current {
                    match server_content(&client, &room, POWER_LEVEL_TAGS_EVENT).await {
                        Ok(content) => {
                            cache.insert(
                                room.room_id().to_owned(),
                                content.clone(),
                                Instant::now(),
                            );
                            tx.send_if_modified(|tags| replace_role_tags(tags, content));
                            current = true;
                        }
                        Err(err) => warn!("loading the role names failed: {err:#}"),
                    }
                }
                match updates.recv().await {
                    Ok(RoomUpdate::Joined { updates, .. })
                        if updates.timeline.limited
                            || brings_role_tags(&updates.state, &updates.timeline.events) =>
                    {
                        cache.invalidate(room.room_id());
                        current = false;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        cache.invalidate(room.room_id());
                        current = false;
                    }
                    Err(RecvError::Closed) => return,
                }
            }
        };
        tokio::select! {
            _ = tx.closed() => {},
            _ = refresh => {},
        }
    });
    rx
}

/// A missing or cleared event resets the tags. A failed request never
/// reaches this function, leaving the last good version in place.
fn replace_role_tags(tags: &mut Value, content: Value) -> bool {
    if *tags == content {
        return false;
    }
    *tags = content;
    true
}

/// Whether a sync update carries a new version of the role names.
pub(crate) fn brings_role_tags(state: &State, timeline: &[TimelineEvent]) -> bool {
    has_state_type(state, timeline, |kind| kind == POWER_LEVEL_TAGS_EVENT)
}

/// State can arrive alongside the timeline or as an event inside it.
pub(crate) fn has_state_type(
    state: &State,
    timeline: &[TimelineEvent],
    matches: impl Fn(&str) -> bool,
) -> bool {
    let (State::Before(state) | State::After(state)) = state;
    state
        .iter()
        .map(|event| event.get_field::<String>("type"))
        .chain(
            timeline
                .iter()
                .map(|event| event.raw().get_field::<String>("type")),
        )
        .any(|kind| kind.ok().flatten().as_deref().is_some_and(&matches))
}

/// `tags` is the content of the role names' event, which the store does not
/// have: see [`Core::watch_room_settings`].
async fn load_roles(room: &Room, tags: &Value) -> RoomRoles {
    let levels = state_content(room, POWER_LEVELS_EVENT).await;
    RoomRoles::new(
        levels,
        tags,
        founders(room).await,
        room.own_user_id().as_str(),
    )
}

async fn load(room: &Room, role_tags: &Value, retention: Option<Retention>) -> RoomSettings {
    let display_name = match room.display_name().await {
        Ok(name) => name.to_string(),
        Err(_) => room.room_id().to_string(),
    };
    let encrypted = match room.latest_encryption_state().await {
        Ok(state) if !state.is_unknown() => Some(state.is_encrypted()),
        _ => None,
    };
    let levels = room.power_levels_or_default().await;
    RoomSettings {
        room_id: room.room_id().to_string(),
        is_space: room.is_space(),
        display_name,
        name: room.name().unwrap_or_default(),
        topic: room.topic().unwrap_or_default(),
        avatar_url: room.avatar_url().map(|url| url.to_string()),
        addresses: PublishedAddresses::new(
            room.canonical_alias().map(|alias| alias.to_string()),
            room.alt_aliases().iter().map(ToString::to_string),
        ),
        encrypted,
        join_rule: JoinRuleSetting::from_sdk(room.join_rule().as_ref()),
        allowed: AllowedMembers::read(&state_content(room, JOIN_RULES_EVENT).await),
        join_support: JoinRuleSupport::of(
            &room
                .clone_info()
                .room_version_rules_or_default()
                .authorization,
        ),
        declared_parents: declared_parents(room).await,
        listable: can_list_in_directory(room.join_rule().as_ref()),
        history: HistorySetting::from_sdk(&room.history_visibility_or_default()),
        everybody_may_call: everybody_may_call(&levels),
        roles: Box::new(load_roles(room, role_tags).await),
        access: settings_access(&levels, room.own_user_id()),
        room_version: room.clone_info().room_version().map(ToString::to_string),
        tombstone: room.tombstone_content().map(|content| Tombstone {
            body: content.body.filter(|body| !body.trim().is_empty()),
            replacement_room_id: content.replacement_room.map(|id| id.to_string()),
        }),
        retention,
    }
}

/// The spaces of the room's `m.space.parent` events. One without servers is
/// how a parent gets removed.
async fn declared_parents(room: &Room) -> Vec<String> {
    let parents = room
        .get_state_events_static::<SpaceParentEventContent>()
        .await
        .unwrap_or_default();
    let mut parents: Vec<String> = parents
        .into_iter()
        .filter_map(|event| match event.deserialize().ok()? {
            SyncOrStrippedState::Sync(SyncStateEvent::Original(event)) => {
                (!event.content.via.is_empty()).then(|| event.state_key.to_string())
            }
            _ => None,
        })
        .collect();
    parents.sort();
    parents
}

fn joined_room(client: &Client, room_id: &str) -> Result<Room> {
    client
        .get_room(&RoomId::parse(room_id)?)
        .filter(|room| room.state() == RoomState::Joined)
        .context(diddy_i18n::t!("You are not in this room."))
}

/// Sets who may join. Where members of spaces get in, the spaces the room names
/// stay, and `spaces` are only for a room that names none; read from the server,
/// so a change that has not synced yet is kept.
async fn set_join_rule(
    client: &Client,
    room: &Room,
    rule: JoinRuleSetting,
    spaces: &[String],
) -> Result<()> {
    let failed = t!("The change was not saved.");
    if !rule.lets_space_members_in() {
        room.privacy_settings()
            .update_join_rule(rule.to_sdk()?)
            .await
            .map_err(crate::tasks::error)
            .context(failed)?;
        return Ok(());
    }
    let current = server_content(client, room, JOIN_RULES_EVENT)
        .await
        .context(failed)?;
    let knock = rule == JoinRuleSetting::KnockRestricted;
    let next = let_space_members_in(&current, spaces, knock)
        .context(diddy_i18n::t!("The room is in no space you are in."))?;
    if next != current {
        room.send_state_event_raw(JOIN_RULES_EVENT, "", next)
            .await
            .map_err(crate::tasks::error)
            .context(failed)?;
    }
    Ok(())
}

/// Writes the power levels that let everybody call, or not. Starts from the
/// server's current content, so a change that has not synced yet is kept.
async fn set_everybody_may_call(client: &Client, room: &Room, allow: bool) -> Result<()> {
    let failed = t!("The change was not saved.");
    let request = get_state_event_for_key::v3::Request::new(
        room.room_id().to_owned(),
        StateEventType::RoomPowerLevels,
        String::new(),
    );
    let raw = client
        .send(request)
        .await
        .map_err(crate::tasks::error)
        .context(failed)?
        .into_content();
    let mut content: serde_json::Value = serde_json::from_str(raw.json().get()).context(failed)?;
    let current: RoomPowerLevelsEventContent =
        serde_json::from_value(content.clone()).context(failed)?;

    // Who the creators are comes from the room, the levels from the server.
    let mut levels = room.power_levels_or_default().await;
    levels.users = current.users;
    levels.users_default = current.users_default;
    levels.events = current.events;
    levels.events_default = current.events_default;
    levels.state_default = current.state_default;

    let changes = call_level_changes(&levels, allow);
    if changes.is_empty() {
        return Ok(());
    }
    if let Some(required) = level_missing_for(&levels, room.own_user_id(), &changes) {
        bail!(t!(
            "You need power level {{level}} to change who can call.",
            level = required
        ));
    }
    apply_level_changes(&mut content, &changes);
    room.send_state_event_raw("m.room.power_levels", "", content)
        .await
        .map_err(crate::tasks::error)
        .context(failed)?;
    Ok(())
}

/// Writes new levels for some permissions in one state event.
async fn set_permissions(
    client: &Client,
    room: &Room,
    changes: &[(Permission, i64)],
) -> Result<()> {
    let failed = t!("The change was not saved.");
    let content = server_content(client, room, POWER_LEVELS_EVENT)
        .await
        .context(failed)?;
    // Writing levels where there are none would take away the creator's.
    if !content.is_object() {
        bail!(diddy_i18n::t!("The room's power levels could not be read."));
    }
    let me = room.own_user_id().as_str();
    let own_level =
        RoomRoles::new(content.clone(), &Value::Null, founders(room).await, me).own_level;
    let next = with_permissions(&content, changes, own_level).map_err(anyhow::Error::msg)?;
    if next != content {
        room.send_state_event_raw(POWER_LEVELS_EVENT, "", next)
            .await
            .map_err(crate::tasks::error)
            .context(failed)?;
    }
    Ok(())
}

/// Writes the names of the power levels, changed by `change`.
async fn change_roles(
    cache: &RoleTagCache,
    client: &Client,
    room: &Room,
    change: impl FnOnce(&Value) -> Value,
) -> Result<()> {
    let failed = t!("The role was not saved.");
    let tags = server_content(client, room, POWER_LEVEL_TAGS_EVENT)
        .await
        .context(failed)?;
    let next = change(&tags);
    room.send_state_event_raw(POWER_LEVEL_TAGS_EVENT, "", next.clone())
        .await
        .map_err(crate::tasks::error)
        .context(failed)?;
    cache.insert(room.room_id().to_owned(), next, Instant::now());
    Ok(())
}

/// Keeps [`CoreEvent::RoomSettings`] coming until dropped.
pub struct RoomSettingsWatch(crate::tasks::task::AbortHandle);

impl Drop for RoomSettingsWatch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Core {
    /// Reports the room's settings now and after every change to them.
    pub fn watch_room_settings(&self, room_id: String) -> RoomSettingsWatch {
        let task = self.spawn(self.clone().stream_room_settings(room_id));
        RoomSettingsWatch(task.abort_handle())
    }

    async fn stream_room_settings(self, room_id: String) {
        let found = async {
            let client = self.client().await?;
            let room = joined_room(&client, &room_id)?;
            anyhow::Ok((client, room))
        };
        let (client, room) = match found.await {
            Ok(found) => found,
            Err(err) => {
                warn!("loading the room settings failed: {err:#}");
                return;
            }
        };
        // Subscribed before the first read, so no change falls in between.
        let mut updates = client.subscribe_to_room_updates(room.room_id());
        let mut last = None;
        let mut roles = watch_role_tags(self.role_tags(), &room).await;
        // Asked for anew when the sheet opens and when it may have changed.
        let mut retention_age = Duration::ZERO;
        loop {
            let tags = roles.borrow_and_update().clone();
            let retention = self
                .retention_content(&room, retention_age)
                .await
                .map(|content| Retention::from_content(&content));
            retention_age = Duration::MAX;
            let settings = load(&room, &tags, retention).await;
            if last.as_ref() != Some(&settings) {
                last = Some(settings.clone());
                self.emit(CoreEvent::RoomSettings(settings));
            }
            tokio::select! {
                result = roles.changed() => if result.is_err() { break; },
                result = updates.recv() => {
                    if matches!(result, Err(RecvError::Closed)) {
                        break;
                    }
                    if may_change_retention(&result) {
                        retention_age = Duration::ZERO;
                    }
                }
            }
        }
    }

    /// Whether the server's public room directory lists the room. Not part
    /// of the room's state, so it is asked for and does not come with sync.
    pub fn directory_listing(&self, room_id: String) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let visibility = room
                .privacy_settings()
                .get_room_visibility()
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not read the directory listing."))?;
            Ok(visibility == Visibility::Public)
        })
    }

    /// Applies one change. The new value arrives with the next sync.
    pub fn change_room(&self, room_id: String, change: RoomChange) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = joined_room(&client, &room_id)?;
            let levels = room.power_levels_or_default().await;
            if let Some(reason) =
                settings_access(&levels, room.own_user_id()).denial(change.setting())
            {
                bail!("{reason}");
            }
            let failed = t!("The change was not saved.");
            match change {
                RoomChange::Name(name) => {
                    room.set_name(name.trim().to_owned())
                        .await
                        .map_err(crate::tasks::error)
                        .context(failed)?;
                }
                RoomChange::Topic(topic) => {
                    room.set_room_topic(topic.trim())
                        .await
                        .map_err(crate::tasks::error)
                        .context(failed)?;
                }
                RoomChange::Avatar(path) => {
                    let max = core.max_upload_size().await.ok().flatten();
                    let avatar =
                        crate::tasks::task::spawn_blocking(move || read_avatar(&path, max))
                            .await
                            .map_err(crate::tasks::error)
                            .context("reading the picture was interrupted")??;
                    room.upload_avatar(&avatar.mime, avatar.bytes, Some(avatar.info))
                        .await
                        .map_err(crate::tasks::error)
                        .context(failed)?;
                }
                RoomChange::RemoveAvatar => {
                    room.remove_avatar()
                        .await
                        .map_err(crate::tasks::error)
                        .context(failed)?;
                }
                RoomChange::Addresses(change) => {
                    change_published(&client, &room, &change).await?;
                }
                RoomChange::EnableEncryption => {
                    room.enable_encryption()
                        .await
                        .map_err(crate::tasks::error)
                        .context(failed)?;
                }
                RoomChange::JoinRule { rule, spaces } => {
                    set_join_rule(&client, &room, rule, &spaces).await?;
                }
                RoomChange::History(history) => {
                    room.privacy_settings()
                        .update_room_history_visibility(history.to_sdk()?)
                        .await
                        .map_err(crate::tasks::error)
                        .context(failed)?;
                }
                RoomChange::EverybodyMayCall(allow) => {
                    set_everybody_may_call(&client, &room, allow).await?;
                }
                RoomChange::Directory(listed) => {
                    room.privacy_settings()
                        .update_room_visibility(visibility_for(listed))
                        .await
                        .map_err(crate::tasks::error)
                        .context(failed)?;
                }
                RoomChange::Permissions(changes) => {
                    set_permissions(&client, &room, &changes).await?;
                }
                RoomChange::SaveRole(role) => {
                    let change = |tags: &Value| with_role(tags, &role);
                    change_roles(core.role_tags(), &client, &room, change).await?;
                }
                RoomChange::RemoveRole(level) => {
                    let change = |tags: &Value| without_role(tags, level);
                    change_roles(core.role_tags(), &client, &room, change).await?;
                }
                RoomChange::Retention(max) => {
                    core.set_retention(&room, max).await?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::{
        events::room::power_levels::RoomPowerLevelsSource, int,
        room_version_rules::AuthorizationRules, user_id,
    };

    /// The specification's defaults: members are 0, state changes need 50.
    fn levels() -> RoomPowerLevels {
        RoomPowerLevels::new(
            RoomPowerLevelsSource::None,
            &AuthorizationRules::V1,
            Vec::new(),
        )
    }

    fn allowed(access: &SettingsAccess) -> Vec<RoomSetting> {
        RoomSetting::ALL
            .into_iter()
            .filter(|setting| access.denial(*setting).is_none())
            .collect()
    }

    #[test]
    fn members_may_change_nothing_by_default() {
        let access = settings_access(&levels(), user_id!("@me:example.org"));
        assert_eq!(allowed(&access), []);
        assert_eq!(
            access.denial(RoomSetting::Name),
            Some("You need power level 50 to change the name; yours is 0.")
        );
    }

    #[test]
    fn moderators_may_change_what_needs_their_level_or_less() {
        let me = user_id!("@me:example.org");
        let mut levels = levels();
        levels.users.insert(me.to_owned(), int!(50));
        assert_eq!(allowed(&settings_access(&levels, me)), RoomSetting::ALL);

        levels
            .events
            .insert(StateEventType::RoomEncryption.into(), int!(100));
        levels
            .events
            .insert(StateEventType::RoomJoinRules.into(), int!(75));
        let access = settings_access(&levels, me);
        assert_eq!(
            allowed(&access),
            [
                RoomSetting::Name,
                RoomSetting::Topic,
                RoomSetting::Avatar,
                RoomSetting::CanonicalAlias,
                RoomSetting::HistoryVisibility,
                RoomSetting::Calls,
                RoomSetting::Directory,
                RoomSetting::Permissions,
                RoomSetting::Roles,
                RoomSetting::Upgrade,
                RoomSetting::Retention,
            ]
        );
        assert_eq!(
            access.denial(RoomSetting::Encryption),
            Some("You need power level 100 to enable encryption; yours is 50.")
        );
    }

    #[test]
    fn each_setting_is_checked_against_its_own_state_event() {
        let me = user_id!("@me:example.org");
        for open in RoomSetting::ALL {
            let mut levels = levels();
            levels.events.insert(open.state_event().into(), int!(0));
            let sharing: Vec<RoomSetting> = RoomSetting::ALL
                .into_iter()
                .filter(|setting| setting.state_event() == open.state_event())
                .collect();
            assert_eq!(allowed(&settings_access(&levels, me)), sharing);
        }
    }

    #[test]
    fn retention_follows_the_level_under_the_name_servers_read() {
        let me = user_id!("@me:example.org");
        let content: RoomPowerLevelsEventContent =
            serde_json::from_value(serde_json::json!({"events": {"m.room.retention": 0}})).unwrap();
        let mut levels = levels();
        levels.events = content.events;
        let access = settings_access(&levels, me);
        assert_eq!(access.denial(RoomSetting::Retention), None);
        assert!(access.denial(RoomSetting::Name).is_some());
    }

    #[test]
    fn whoever_may_set_the_address_may_list_the_room() {
        let me = user_id!("@me:example.org");
        let mut levels = levels();
        levels
            .events
            .insert(StateEventType::RoomCanonicalAlias.into(), int!(0));
        assert_eq!(
            allowed(&settings_access(&levels, me)),
            [RoomSetting::CanonicalAlias, RoomSetting::Directory]
        );
    }

    #[test]
    fn only_rooms_strangers_can_reach_may_be_listed() {
        use matrix_sdk::ruma::events::room::join_rules::Restricted;
        for rule in [
            JoinRule::Public,
            JoinRule::Knock,
            JoinRule::KnockRestricted(Restricted::new(Vec::new())),
        ] {
            assert!(can_list_in_directory(Some(&rule)), "{rule:?}");
        }
        for rule in [
            JoinRule::Invite,
            JoinRule::Restricted(Restricted::new(Vec::new())),
        ] {
            assert!(!can_list_in_directory(Some(&rule)), "{rule:?}");
        }
        assert!(!can_list_in_directory(None));
        assert_eq!(visibility_for(true), Visibility::Public);
        assert_eq!(visibility_for(false), Visibility::Private);
    }

    #[test]
    fn who_can_call_cannot_be_changed_past_ones_own_level() {
        let me = user_id!("@me:example.org");
        let mut levels = levels();
        levels.users.insert(me.to_owned(), int!(50));
        assert_eq!(
            settings_access(&levels, me).denial(RoomSetting::Calls),
            None
        );
        levels
            .events
            .insert("org.matrix.msc3401.call.member".into(), int!(100));
        assert_eq!(
            settings_access(&levels, me).denial(RoomSetting::Calls),
            Some("You need power level 100 to change who can call; yours is 50.")
        );
    }

    /// Space members could join, somebody chose another rule, and there was no
    /// way back. The spaces the room names are the server's word, not ours.
    #[tokio::test]
    async fn members_of_spaces_can_be_let_in_again() {
        use matrix_sdk::ruma::room_id;
        use matrix_sdk::test_utils::mocks::MatrixMockServer;
        use matrix_sdk::test_utils::wiremock::matchers::{method, path_regex};
        use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};
        use serde_json::json;

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        let rules = |rule: &str, spaces: &[&str]| {
            let allow: Vec<Value> = spaces
                .iter()
                .map(|id| json!({ "type": "m.room_membership", "room_id": id }))
                .collect();
            json!({ "join_rule": rule, "allow": allow })
        };
        let parent = ["!space:example.org".to_owned()];
        for (current, rule, expected) in [
            (
                json!({ "join_rule": "invite" }),
                JoinRuleSetting::Restricted,
                rules("restricted", &["!space:example.org"]),
            ),
            (
                rules("restricted", &["!other:example.org"]),
                JoinRuleSetting::KnockRestricted,
                rules("knock_restricted", &["!other:example.org"]),
            ),
        ] {
            server.server().reset().await;
            Mock::given(method("GET"))
                .and(path_regex("/state/m.room.join_rules"))
                .respond_with(ResponseTemplate::new(200).set_body_json(current))
                .mount(server.server())
                .await;
            Mock::given(method("PUT"))
                .and(path_regex("/state/m.room.join_rules"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({ "event_id": "$new" })),
                )
                .mount(server.server())
                .await;
            set_join_rule(&client, &room, rule, &parent).await.unwrap();
            let requests = server.server().received_requests().await.unwrap();
            let sent = requests
                .iter()
                .find(|request| request.method.as_str() == "PUT");
            let sent: Value = sent.expect("nothing was sent").body_json().unwrap();
            assert_eq!(sent, expected);
        }
    }

    #[test]
    fn join_rules_and_history_round_trip() {
        use matrix_sdk::ruma::events::room::join_rules::Restricted;
        for rule in [
            JoinRuleSetting::Invite,
            JoinRuleSetting::Knock,
            JoinRuleSetting::Public,
        ] {
            let sdk = rule.to_sdk().unwrap();
            assert_eq!(JoinRuleSetting::from_sdk(Some(&sdk)), rule);
        }
        assert_eq!(JoinRuleSetting::from_sdk(None), JoinRuleSetting::Invite);
        assert!(JoinRuleSetting::Restricted.to_sdk().is_err());
        for (sdk, rule) in [
            (
                JoinRule::Restricted(Restricted::new(Vec::new())),
                JoinRuleSetting::Restricted,
            ),
            (
                JoinRule::KnockRestricted(Restricted::new(Vec::new())),
                JoinRuleSetting::KnockRestricted,
            ),
        ] {
            assert_eq!(JoinRuleSetting::from_sdk(Some(&sdk)), rule);
        }
        for history in [
            HistorySetting::Shared,
            HistorySetting::Invited,
            HistorySetting::Joined,
            HistorySetting::WorldReadable,
        ] {
            let sdk = history.to_sdk().unwrap();
            assert_eq!(HistorySetting::from_sdk(&sdk), history);
        }
        assert!(HistorySetting::Other.to_sdk().is_err());
    }

    #[test]
    fn only_pictures_within_the_limit_become_avatars() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("avatar.png");
        image::RgbaImage::new(3, 2).save(&picture).unwrap();
        let avatar = read_avatar(&picture, None).unwrap();
        assert_eq!(avatar.mime, mime::IMAGE_PNG);
        assert_eq!(avatar.info.width, Some(UInt::from(3u32)));
        assert_eq!(avatar.info.height, Some(UInt::from(2u32)));
        assert!(read_avatar(&picture, Some(1)).is_err());

        let text = dir.path().join("notes.png");
        std::fs::write(&text, "not a picture").unwrap();
        assert!(read_avatar(&text, None).is_err());
    }

    #[test]
    fn role_updates_replace_custom_names_and_colours_in_both_views() {
        use crate::senders::{RoomSenders, parse_tags, power_tag};
        let mut tags = Value::Null;
        let custom = serde_json::json!({"50": {"name": "Helper", "color": "#def"}});
        assert!(replace_role_tags(&mut tags, custom.clone()));
        assert!(!replace_role_tags(&mut tags, custom));
        let check = |tags: &Value, name: &str, color: &str| {
            let levels = serde_json::json!({"users":{"@a:x.org":50}});
            let senders = RoomSenders::new(
                &levels,
                tags,
                Default::default(),
                Default::default(),
                Vec::new(),
            );
            let tag = senders.tag_of("@a:x.org");
            assert_eq!(tag, power_tag(50, &parse_tags(tags)));
            assert_eq!(tag.name, name);
            assert_eq!(tag.color.as_deref(), Some(color));
        };
        check(&tags, "Helper", "#def");
        assert!(replace_role_tags(
            &mut tags,
            serde_json::json!({
                "50": {"name": "Guide", "color": "#123456"}
            })
        ));
        check(&tags, "Guide", "#123456");
        assert!(replace_role_tags(&mut tags, Value::Null));
        check(&tags, "Moderator", "#2fb556");
    }

    #[test]
    fn new_role_names_are_noticed_in_the_timeline_and_state() {
        use matrix_sdk::ruma::serde::Raw;
        let event = |kind: &str| {
            let json = format!(r#"{{"type":"{kind}","state_key":"","content":{{}}}}"#);
            TimelineEvent::from_plaintext(Raw::from_json_string(json).unwrap())
        };
        let state = State::Before(Vec::new());
        assert!(brings_role_tags(
            &state,
            &[event("m.room.message"), event(POWER_LEVEL_TAGS_EVENT)]
        ));
        assert!(!brings_role_tags(
            &state,
            &[event("m.room.message"), event("m.room.power_levels")]
        ));
        assert!(!brings_role_tags(&state, &[]));
        let roles = Raw::from_json_string(format!(
            r#"{{"type":"{POWER_LEVEL_TAGS_EVENT}","state_key":"","content":{{}}}}"#
        ))
        .unwrap();
        assert!(brings_role_tags(&State::After(vec![roles]), &[]));
    }

    #[test]
    fn role_tag_cache_expires_invalidates_and_evicts_oldest() {
        let cache = RoleTagCache::default();
        let now = Instant::now();
        let room_a = RoomId::parse("!a:example.org").unwrap();
        let tags_a = serde_json::json!({"50": {"name": "Mod"}});
        cache.insert(room_a.clone(), tags_a.clone(), now);
        assert_eq!(
            cache.fresh(&room_a, now + Duration::from_secs(60)),
            Some(tags_a)
        );
        assert_eq!(cache.fresh(&room_a, now + ROLE_TAGS_TTL), None);

        cache.invalidate(&room_a);
        assert_eq!(cache.fresh(&room_a, now), None);

        for i in 0..=ROLE_TAGS_CACHE_LIMIT {
            let id = RoomId::parse(format!("!r{i}:example.org")).unwrap();
            cache.insert(id, Value::Null, now + Duration::from_secs(i as u64));
        }
        assert_eq!(
            cache.fresh(
                &RoomId::parse("!r0:example.org").unwrap(),
                now + Duration::from_secs(ROLE_TAGS_CACHE_LIMIT as u64)
            ),
            None
        );
        assert_eq!(
            cache.fresh(
                &RoomId::parse(format!("!r{ROLE_TAGS_CACHE_LIMIT}:example.org")).unwrap(),
                now + Duration::from_secs(ROLE_TAGS_CACHE_LIMIT as u64)
            ),
            Some(Value::Null)
        );
    }

    #[test]
    fn changes_name_the_setting_they_need() {
        assert_eq!(RoomChange::RemoveAvatar.setting(), RoomSetting::Avatar);
        assert_eq!(
            RoomChange::EnableEncryption.setting(),
            RoomSetting::Encryption
        );
    }
}
