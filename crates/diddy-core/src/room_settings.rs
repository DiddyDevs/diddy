//! The settings of one room: the plain-data snapshot behind the settings
//! dialog, who may change what, and the changes themselves.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use matrix_sdk::deserialized_responses::{RawAnySyncOrStrippedState, TimelineEvent};
use matrix_sdk::ruma::{
    RoomId, UInt, UserId,
    api::client::{room::Visibility, state::get_state_event_for_key},
    api::error::ErrorKind,
    events::{
        StateEventType,
        room::{
            avatar::ImageInfo,
            history_visibility::HistoryVisibility,
            join_rules::JoinRule,
            power_levels::{RoomPowerLevels, RoomPowerLevelsEventContent, UserPowerLevel},
        },
    },
};
use matrix_sdk::sync::RoomUpdate;
use matrix_sdk::{Client, Room, RoomState};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

use crate::call_permissions::{
    apply_level_changes, call_level_changes, everybody_may_call, level_missing_for,
};
use crate::events::CoreEvent;
use crate::media_message::{check_upload_size, guess_mime};
use crate::room_access::Tombstone;
use crate::room_address::{AddressChange, PublishedAddresses, change_published};
use crate::room_permissions::{NewRole, Permission, RoomRoles, with_permissions, with_role};
use crate::senders::{POWER_LEVEL_TAGS_EVENT, creators};
use crate::service::{Core, CoreFuture};

const POWER_LEVELS_EVENT: &str = "m.room.power_levels";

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
}

impl RoomSetting {
    pub const ALL: [Self; 12] = [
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
    ];

    /// The state event a change sends, which is what power levels govern.
    /// The directory is not room state; like the previous client, whoever
    /// may set the address may list the room.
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
        }
    }

    /// Completes "You need power level 50 to …".
    fn action(self) -> &'static str {
        match self {
            Self::Name => "change the name",
            Self::Topic => "change the topic",
            Self::Avatar => "change the avatar",
            Self::CanonicalAlias => "change the address",
            Self::Encryption => "enable encryption",
            Self::JoinRule => "change who can join",
            Self::HistoryVisibility => "change who can read the history",
            Self::Calls => "change who can call",
            Self::Directory => "change the directory listing",
            Self::Permissions => "change permissions",
            Self::Roles => "edit power levels",
            Self::Upgrade => "upgrade the room",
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
            let own = match levels.for_user(user) {
                UserPowerLevel::Int(level) => format!("; yours is {}", i64::from(level)),
                _ => String::new(),
            };
            let reason = format!(
                "You need power level {required} to {}{own}.",
                setting.action()
            );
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
    /// Members of certain spaces. Set with other clients: shown, not offered.
    Restricted,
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
            Some(JoinRule::Restricted(_) | JoinRule::KnockRestricted(_)) => Self::Restricted,
            Some(_) => Self::Other,
        }
    }

    fn to_sdk(self) -> Result<JoinRule> {
        Ok(match self {
            Self::Invite => JoinRule::Invite,
            Self::Knock => JoinRule::Knock,
            Self::Public => JoinRule::Public,
            Self::Restricted | Self::Other => bail!("That rule cannot be set here."),
        })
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
            Self::Other => bail!("That setting cannot be chosen here."),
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
    /// Whether the room's version supports asking to join.
    pub knock_supported: bool,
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
    JoinRule(JoinRuleSetting),
    History(HistorySetting),
    /// Let everybody call, or go back to the room's defaults.
    EverybodyMayCall(bool),
    /// List the room in the server's public directory, or take it out.
    Directory(bool),
    /// New levels for some permissions, written in one go.
    Permissions(Vec<(Permission, i64)>),
    /// Names a power level.
    AddRole(NewRole),
}

impl RoomChange {
    pub fn setting(&self) -> RoomSetting {
        match self {
            Self::Name(_) => RoomSetting::Name,
            Self::Topic(_) => RoomSetting::Topic,
            Self::Avatar(_) | Self::RemoveAvatar => RoomSetting::Avatar,
            Self::Addresses(_) => RoomSetting::CanonicalAlias,
            Self::EnableEncryption => RoomSetting::Encryption,
            Self::JoinRule(_) => RoomSetting::JoinRule,
            Self::History(_) => RoomSetting::HistoryVisibility,
            Self::EverybodyMayCall(_) => RoomSetting::Calls,
            Self::Directory(_) => RoomSetting::Directory,
            Self::Permissions(_) => RoomSetting::Permissions,
            Self::AddRole(_) => RoomSetting::Roles,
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
    let size = std::fs::metadata(path).with_context(unreadable)?.len();
    check_upload_size(size, max_size)?;
    let bytes = std::fs::read(path).with_context(unreadable)?;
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
        bail!("Choose a PNG, JPEG, GIF or WebP picture.");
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
async fn server_content(client: &Client, room: &Room, event_type: &str) -> Result<Value> {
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
        Err(err) => Err(err.into()),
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

/// Whether a sync update carries a new version of the role names.
fn brings_role_tags(timeline: &[TimelineEvent]) -> bool {
    timeline.iter().any(|event| {
        let kind = event.raw().get_field::<String>("type");
        kind.ok().flatten().as_deref() == Some(POWER_LEVEL_TAGS_EVENT)
    })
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

async fn load(room: &Room, role_tags: &Value) -> RoomSettings {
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
        knock_supported: room
            .clone_info()
            .room_version_rules_or_default()
            .authorization
            .knocking,
        listable: can_list_in_directory(room.join_rule().as_ref()),
        history: HistorySetting::from_sdk(&room.history_visibility_or_default()),
        everybody_may_call: everybody_may_call(&levels),
        roles: Box::new(load_roles(room, role_tags).await),
        access: settings_access(&levels, room.own_user_id()),
        room_version: room
            .clone_info()
            .room_version()
            .map(ToString::to_string),
        tombstone: room.tombstone_content().map(|content| Tombstone {
            body: content.body.filter(|body| !body.trim().is_empty()),
            replacement_room_id: content.replacement_room.map(|id| id.to_string()),
        }),
    }
}

fn joined_room(client: &Client, room_id: &str) -> Result<Room> {
    client
        .get_room(&RoomId::parse(room_id)?)
        .filter(|room| room.state() == RoomState::Joined)
        .context("You are not in this room.")
}

/// Writes the power levels that let everybody call, or not. Starts from the
/// server's current content, so a change that has not synced yet is kept.
async fn set_everybody_may_call(client: &Client, room: &Room, allow: bool) -> Result<()> {
    let failed = "The change was not saved.";
    let request = get_state_event_for_key::v3::Request::new(
        room.room_id().to_owned(),
        StateEventType::RoomPowerLevels,
        String::new(),
    );
    let raw = client.send(request).await.context(failed)?.into_content();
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
        bail!("You need power level {required} to change who can call.");
    }
    apply_level_changes(&mut content, &changes);
    room.send_state_event_raw("m.room.power_levels", "", content)
        .await
        .context(failed)?;
    Ok(())
}

/// Writes new levels for some permissions in one state event.
async fn set_permissions(
    client: &Client,
    room: &Room,
    changes: &[(Permission, i64)],
) -> Result<()> {
    let failed = "The change was not saved.";
    let content = server_content(client, room, POWER_LEVELS_EVENT)
        .await
        .context(failed)?;
    // Writing levels where there are none would take away the creator's.
    if !content.is_object() {
        bail!("The room's power levels could not be read.");
    }
    let me = room.own_user_id().as_str();
    let own_level =
        RoomRoles::new(content.clone(), &Value::Null, founders(room).await, me).own_level;
    let next = with_permissions(&content, changes, own_level).map_err(anyhow::Error::msg)?;
    if next != content {
        room.send_state_event_raw(POWER_LEVELS_EVENT, "", next)
            .await
            .context(failed)?;
    }
    Ok(())
}

async fn add_role(client: &Client, room: &Room, role: &NewRole) -> Result<()> {
    let failed = "The role was not saved.";
    let tags = server_content(client, room, POWER_LEVEL_TAGS_EVENT)
        .await
        .context(failed)?;
    room.send_state_event_raw(POWER_LEVEL_TAGS_EVENT, "", with_role(&tags, role))
        .await
        .context(failed)?;
    Ok(())
}

/// Keeps [`CoreEvent::RoomSettings`] coming until dropped.
pub struct RoomSettingsWatch(tokio::task::AbortHandle);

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
        // Sliding sync never puts the role names into the store: their event
        // is not among the state it asks for, and it takes no state from the
        // timeline. So the server is asked, now and whenever a new version
        // comes by.
        let mut role_tags = state_content(&room, POWER_LEVEL_TAGS_EVENT).await;
        let mut role_tags_current = false;
        loop {
            let settings = load(&room, &role_tags).await;
            if last.as_ref() != Some(&settings) {
                last = Some(settings.clone());
                self.emit(CoreEvent::RoomSettings(settings));
            }
            // Asked after the settings are out, so a slow answer holds
            // nothing up.
            if !role_tags_current {
                match server_content(&client, &room, POWER_LEVEL_TAGS_EVENT).await {
                    Ok(content) => {
                        role_tags = content;
                        role_tags_current = true;
                        continue;
                    }
                    Err(err) => warn!("loading the role names failed: {err:#}"),
                }
            }
            match updates.recv().await {
                Ok(RoomUpdate::Joined { updates, .. })
                    if brings_role_tags(&updates.timeline.events) =>
                {
                    role_tags_current = false;
                }
                Ok(_) => {}
                // A new version may have been among the missed ones.
                Err(RecvError::Lagged(_)) => role_tags_current = false,
                Err(RecvError::Closed) => break,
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
                .context("Could not read the directory listing.")?;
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
            let failed = "The change was not saved.";
            match change {
                RoomChange::Name(name) => {
                    room.set_name(name.trim().to_owned())
                        .await
                        .context(failed)?;
                }
                RoomChange::Topic(topic) => {
                    room.set_room_topic(topic.trim()).await.context(failed)?;
                }
                RoomChange::Avatar(path) => {
                    let max = core.max_upload_size().await.ok().flatten();
                    let avatar = tokio::task::spawn_blocking(move || read_avatar(&path, max))
                        .await
                        .context("reading the picture was interrupted")??;
                    room.upload_avatar(&avatar.mime, avatar.bytes, Some(avatar.info))
                        .await
                        .context(failed)?;
                }
                RoomChange::RemoveAvatar => {
                    room.remove_avatar().await.context(failed)?;
                }
                RoomChange::Addresses(change) => {
                    change_published(&client, &room, &change).await?;
                }
                RoomChange::EnableEncryption => {
                    room.enable_encryption().await.context(failed)?;
                }
                RoomChange::JoinRule(rule) => {
                    room.privacy_settings()
                        .update_join_rule(rule.to_sdk()?)
                        .await
                        .context(failed)?;
                }
                RoomChange::History(history) => {
                    room.privacy_settings()
                        .update_room_history_visibility(history.to_sdk()?)
                        .await
                        .context(failed)?;
                }
                RoomChange::EverybodyMayCall(allow) => {
                    set_everybody_may_call(&client, &room, allow).await?;
                }
                RoomChange::Directory(listed) => {
                    room.privacy_settings()
                        .update_room_visibility(visibility_for(listed))
                        .await
                        .context(failed)?;
                }
                RoomChange::Permissions(changes) => {
                    set_permissions(&client, &room, &changes).await?;
                }
                RoomChange::AddRole(role) => {
                    add_role(&client, &room, &role).await?;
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

    #[test]
    fn join_rules_and_history_round_trip() {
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
    fn new_role_names_are_noticed_in_the_timeline() {
        use matrix_sdk::ruma::serde::Raw;
        let event = |kind: &str| {
            let json = format!(r#"{{"type":"{kind}","state_key":"","content":{{}}}}"#);
            TimelineEvent::from_plaintext(Raw::from_json_string(json).unwrap())
        };
        assert!(brings_role_tags(&[
            event("m.room.message"),
            event(POWER_LEVEL_TAGS_EVENT)
        ]));
        assert!(!brings_role_tags(&[
            event("m.room.message"),
            event("m.room.power_levels")
        ]));
        assert!(!brings_role_tags(&[]));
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
