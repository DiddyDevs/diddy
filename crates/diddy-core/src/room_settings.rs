//! The settings of one room: the plain-data snapshot behind the settings
//! dialog, who may change what, and the changes themselves.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use matrix_sdk::ruma::{
    OwnedRoomAliasId, RoomAliasId, RoomId, UInt, UserId,
    api::client::{room::Visibility, state::get_state_event_for_key},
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
use matrix_sdk::{Client, Room, RoomState};
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

use crate::call_permissions::{
    apply_level_changes, call_level_changes, everybody_may_call, level_missing_for,
};
use crate::events::CoreEvent;
use crate::media_message::{check_upload_size, guess_mime};
use crate::service::{Core, CoreFuture};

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
}

impl RoomSetting {
    pub const ALL: [Self; 9] = [
        Self::Name,
        Self::Topic,
        Self::Avatar,
        Self::CanonicalAlias,
        Self::Encryption,
        Self::JoinRule,
        Self::HistoryVisibility,
        Self::Calls,
        Self::Directory,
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
            Self::Calls => StateEventType::RoomPowerLevels,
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
    /// What the room is called, also when it has no name of its own.
    pub display_name: String,
    /// The room's own name; empty if it has none.
    pub name: String,
    pub topic: String,
    /// MXC URI of the avatar, when set.
    pub avatar_url: Option<String>,
    /// The main address, `#name:server`.
    pub canonical_alias: Option<String>,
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
    pub access: SettingsAccess,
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
    /// A full address or just its local part; empty removes it.
    CanonicalAlias(String),
    /// Cannot be undone.
    EnableEncryption,
    JoinRule(JoinRuleSetting),
    History(HistorySetting),
    /// Let everybody call, or go back to the room's defaults.
    EverybodyMayCall(bool),
    /// List the room in the server's public directory, or take it out.
    Directory(bool),
}

impl RoomChange {
    pub fn setting(&self) -> RoomSetting {
        match self {
            Self::Name(_) => RoomSetting::Name,
            Self::Topic(_) => RoomSetting::Topic,
            Self::Avatar(_) | Self::RemoveAvatar => RoomSetting::Avatar,
            Self::CanonicalAlias(_) => RoomSetting::CanonicalAlias,
            Self::EnableEncryption => RoomSetting::Encryption,
            Self::JoinRule(_) => RoomSetting::JoinRule,
            Self::History(_) => RoomSetting::HistoryVisibility,
            Self::EverybodyMayCall(_) => RoomSetting::Calls,
            Self::Directory(_) => RoomSetting::Directory,
        }
    }
}

/// Turns what the user typed into a room address on `own_server` unless they
/// named another one. `None` for empty input.
fn parse_alias(input: &str, own_server: &str) -> Result<Option<OwnedRoomAliasId>> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    let rest = input.strip_prefix('#').unwrap_or(input);
    let (local, server) = rest.split_once(':').unwrap_or((rest, own_server));
    let invalid = "That is not a valid address, e.g. #name:example.org.";
    if local.is_empty() || server.is_empty() || input.contains(char::is_whitespace) {
        bail!(invalid);
    }
    RoomAliasId::parse(format!("#{local}:{server}"))
        .map(Some)
        .map_err(|_| anyhow::anyhow!(invalid))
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

async fn load(room: &Room) -> RoomSettings {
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
        display_name,
        name: room.name().unwrap_or_default(),
        topic: room.topic().unwrap_or_default(),
        avatar_url: room.avatar_url().map(|url| url.to_string()),
        canonical_alias: room.canonical_alias().map(|alias| alias.to_string()),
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
        access: settings_access(&levels, room.own_user_id()),
    }
}

fn joined_room(client: &Client, room_id: &str) -> Result<Room> {
    client
        .get_room(&RoomId::parse(room_id)?)
        .filter(|room| room.state() == RoomState::Joined)
        .context("You are not in this room.")
}

/// Points the room's main address at `input`, adding it to the server's
/// directory first if it is new.
async fn set_canonical_alias(client: &Client, room: &Room, input: &str) -> Result<()> {
    let server = client.user_id().context("not logged in")?.server_name();
    let alias = parse_alias(input, server.as_str())?;
    if let Some(alias) = &alias {
        if client.is_room_alias_available(alias).await? {
            client
                .create_room_alias(alias, room.room_id())
                .await
                .context("The server did not accept the address.")?;
        } else if client.resolve_room_alias(alias).await?.room_id != room.room_id() {
            bail!("{alias} already belongs to another room.");
        }
    }
    room.privacy_settings()
        .update_canonical_alias(alias, room.alt_aliases())
        .await?;
    Ok(())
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
        loop {
            let settings = load(&room).await;
            if last.as_ref() != Some(&settings) {
                last = Some(settings.clone());
                self.emit(CoreEvent::RoomSettings(settings));
            }
            if let Err(RecvError::Closed) = updates.recv().await {
                break;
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
                RoomChange::CanonicalAlias(input) => {
                    set_canonical_alias(&client, &room, &input).await?;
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
    fn addresses_default_to_our_server() {
        let parse = |input| {
            parse_alias(input, "example.org").map(|alias| alias.map(|alias| alias.to_string()))
        };
        assert_eq!(parse("").unwrap(), None);
        assert_eq!(parse("  ").unwrap(), None);
        let ours = Some("#lounge:example.org".to_owned());
        assert_eq!(parse("lounge").unwrap(), ours);
        assert_eq!(parse("#lounge").unwrap(), ours);
        assert_eq!(parse(" #lounge:example.org ").unwrap(), ours);
        assert_eq!(
            parse("#lounge:other.net:8448").unwrap(),
            Some("#lounge:other.net:8448".to_owned())
        );
        for bad in ["#", "#:example.org", "#lounge:", "two words"] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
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
    fn changes_name_the_setting_they_need() {
        assert_eq!(RoomChange::RemoveAvatar.setting(), RoomSetting::Avatar);
        assert_eq!(
            RoomChange::EnableEncryption.setting(),
            RoomSetting::Encryption
        );
    }
}
