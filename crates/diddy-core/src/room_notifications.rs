//! Per-room notification levels, the account-wide defaults and keywords.
//!
//! All of it lives in the account's Matrix push rules, edited through the SDK's
//! [`NotificationSettings`], so other clients see the same choices. The server
//! and the SDK evaluate the rules; nothing here filters messages itself.

use std::collections::HashMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use matrix_sdk::Client;
use matrix_sdk::notification_settings::{
    IsEncrypted, IsOneToOne, NotificationSettings, RoomNotificationMode,
};
use matrix_sdk::ruma::{
    RoomId,
    push::{PredefinedOverrideRuleId, RuleKind},
};
use tokio::sync::{Mutex, broadcast::error::RecvError};

use crate::events::{CoreEvent, RoomSummary};
use crate::service::{Core, CoreFuture};

/// How much a room may bother the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotificationLevel {
    /// No rule for this room; the account default applies.
    #[default]
    Default,
    AllMessages,
    /// Only mentions and keywords.
    MentionsOnly,
    /// Nothing at all, mentions included.
    Mute,
}

impl NotificationLevel {
    /// In the order menus show them.
    pub const ALL: [Self; 4] = [
        Self::Default,
        Self::AllMessages,
        Self::MentionsOnly,
        Self::Mute,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::AllMessages => "All messages",
            Self::MentionsOnly => "Mentions and keywords",
            Self::Mute => "Mute",
        }
    }
}

/// The two kinds of room that have their own account-wide default. For push
/// rules a direct chat is a room with exactly two people in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomKind {
    Direct,
    Group,
}

/// The account-wide notification rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationDefaults {
    /// [`NotificationLevel::AllMessages`] or [`NotificationLevel::MentionsOnly`].
    /// `None` if encrypted and unencrypted rooms are set differently, which
    /// another client can do.
    pub direct: Option<NotificationLevel>,
    pub group: Option<NotificationLevel>,
    /// Whether `@room` notifies. `None` if the server has no such rule.
    pub room_mentions: Option<bool>,
    pub keywords: Vec<String>,
    /// Sound, Silent or Off for each kind of message and keyword.
    pub modes: crate::notify_modes::NotifyModes,
    /// How many rooms have a notification mode of their own.
    pub room_overrides: usize,
}

/// The level a room has according to its own push rules, if it has any.
fn level_from_mode(mode: Option<RoomNotificationMode>) -> NotificationLevel {
    match mode {
        None => NotificationLevel::Default,
        Some(RoomNotificationMode::AllMessages) => NotificationLevel::AllMessages,
        Some(RoomNotificationMode::MentionsAndKeywordsOnly) => NotificationLevel::MentionsOnly,
        Some(RoomNotificationMode::Mute) => NotificationLevel::Mute,
    }
}

/// The push rules to write for a level; `None` means deleting the room's rules.
fn mode_for_level(level: NotificationLevel) -> Option<RoomNotificationMode> {
    match level {
        NotificationLevel::Default => None,
        NotificationLevel::AllMessages => Some(RoomNotificationMode::AllMessages),
        NotificationLevel::MentionsOnly => Some(RoomNotificationMode::MentionsAndKeywordsOnly),
        NotificationLevel::Mute => Some(RoomNotificationMode::Mute),
    }
}

/// One setting covers the rules for encrypted and unencrypted rooms.
fn combined_default(
    encrypted: RoomNotificationMode,
    unencrypted: RoomNotificationMode,
) -> Option<NotificationLevel> {
    (encrypted == unencrypted).then(|| level_from_mode(Some(encrypted)))
}

/// Trims a keyword typed by the user. A keyword doubles as the id of its push
/// rule, so the characters the server rejects in ids are refused here.
pub fn normalize_keyword(input: &str) -> Result<String> {
    let keyword = input.trim();
    if keyword.is_empty() {
        bail!(diddy_i18n::t!("Enter a keyword."));
    }
    if keyword.starts_with('.') {
        bail!(diddy_i18n::t!("A keyword cannot start with a dot."));
    }
    if keyword.contains(['/', '\\']) {
        bail!(diddy_i18n::t!("A keyword cannot contain slashes."));
    }
    Ok(keyword.to_owned())
}

/// The session's push rules. One shared handle, because it applies our own
/// changes right away, while a new one would read the store, which only
/// changes with the next sync.
#[derive(Default)]
pub(crate) struct NotificationRules {
    settings: RwLock<Option<NotificationSettings>>,
    /// Cached per-room notification levels; cleared whenever push rules change
    /// so room-list rebuilds do not run N async lookups every sync tick.
    room_levels: RwLock<HashMap<String, NotificationLevel>>,
    /// Generation bumped on every invalidation so an in-flight rebuild cannot
    /// commit stale levels after push rules changed.
    levels_generation: AtomicU64,
    /// Each change is computed from the current rules, so one at a time.
    pub(crate) writes: Mutex<()>,
}

impl NotificationRules {
    pub(crate) async fn attach(&self, client: &Client) {
        let settings = client.notification_settings().await;
        *self.settings.write().expect("notification rules") = Some(settings);
        self.invalidate_levels();
    }

    pub(crate) fn detach(&self) {
        *self.settings.write().expect("notification rules") = None;
        self.invalidate_levels();
    }

    pub(crate) fn invalidate_levels(&self) {
        self.levels_generation.fetch_add(1, Ordering::AcqRel);
        self.room_levels
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn levels_generation(&self) -> u64 {
        self.levels_generation.load(Ordering::Acquire)
    }

    fn cached_level(&self, room_id: &str) -> Option<NotificationLevel> {
        self.room_levels
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(room_id)
            .copied()
    }

    fn cache_levels(&self, generation: u64, entries: Vec<(String, NotificationLevel)>) {
        if entries.is_empty() {
            return;
        }
        let mut cache = self
            .room_levels
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.levels_generation.load(Ordering::Acquire) != generation {
            return;
        }
        for (room_id, level) in entries {
            cache.insert(room_id, level);
        }
    }

    fn get(&self) -> Option<NotificationSettings> {
        self.settings.read().expect("notification rules").clone()
    }
}

async fn read_defaults(settings: &NotificationSettings) -> NotificationDefaults {
    let ruleset = settings.ruleset().await;
    let mode = async |encrypted, one_to_one| {
        settings
            .get_default_room_notification_mode(encrypted, one_to_one)
            .await
    };
    let direct = combined_default(
        mode(IsEncrypted::Yes, IsOneToOne::Yes).await,
        mode(IsEncrypted::No, IsOneToOne::Yes).await,
    );
    let group = combined_default(
        mode(IsEncrypted::Yes, IsOneToOne::No).await,
        mode(IsEncrypted::No, IsOneToOne::No).await,
    );
    let room_mentions = settings
        .is_push_rule_enabled(
            RuleKind::Override,
            PredefinedOverrideRuleId::IsRoomMention.as_str(),
        )
        .await
        .ok();
    NotificationDefaults {
        direct,
        group,
        room_mentions,
        keywords: settings.enabled_keywords().await.into_iter().collect(),
        modes: crate::notify_modes::read_modes(&ruleset),
        room_overrides: crate::notify_modes::room_override_count(&ruleset),
    }
}

impl Core {
    /// Sets how much one room notifies, on every device of the account.
    pub fn set_room_notification_level(
        &self,
        room_id: String,
        level: NotificationLevel,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let room_id = RoomId::parse(&room_id)?;
            let settings = core.push_settings()?;
            let _write = core.notification_rules().writes.lock().await;
            match mode_for_level(level) {
                Some(mode) => settings.set_room_notification_mode(&room_id, mode).await,
                None => settings.delete_user_defined_room_rules(&room_id).await,
            }
            .context(diddy_i18n::t!("Could not change the notification setting."))?;
            core.notification_rules().invalidate_levels();
            // The push rules come back with a later sync; the room list should
            // not wait for it.
            core.emit_room_state(&core.client().await?).await;
            Ok(())
        })
    }

    /// Sets what rooms without a setting of their own notify about.
    pub fn set_default_notification_level(
        &self,
        kind: RoomKind,
        level: NotificationLevel,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let Some(
                mode @ (RoomNotificationMode::AllMessages
                | RoomNotificationMode::MentionsAndKeywordsOnly),
            ) = mode_for_level(level)
            else {
                bail!(diddy_i18n::t!(
                    "The default is either all messages or mentions and keywords."
                ));
            };
            let one_to_one = IsOneToOne::from(kind == RoomKind::Direct);
            let settings = core.push_settings()?;
            let _write = core.notification_rules().writes.lock().await;
            for encrypted in [IsEncrypted::No, IsEncrypted::Yes] {
                settings
                    .set_default_room_notification_mode(encrypted, one_to_one, mode)
                    .await
                    .context(diddy_i18n::t!("Could not change the default."))?;
            }
            core.emit_notification_defaults(&settings).await;
            Ok(())
        })
    }

    /// Whether messages that mention `@room` notify.
    pub fn set_room_mentions_enabled(&self, enabled: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let settings = core.push_settings()?;
            let _write = core.notification_rules().writes.lock().await;
            settings
                .set_push_rule_enabled(
                    RuleKind::Override,
                    PredefinedOverrideRuleId::IsRoomMention.as_str(),
                    enabled,
                )
                .await
                .context(diddy_i18n::t!("Could not change the @room setting."))?;
            core.emit_notification_defaults(&settings).await;
            Ok(())
        })
    }

    pub fn add_notification_keyword(&self, keyword: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let keyword = normalize_keyword(&keyword)?;
            let settings = core.push_settings()?;
            let _write = core.notification_rules().writes.lock().await;
            settings
                .add_keyword(keyword.clone())
                .await
                .context(diddy_i18n::t!("Could not add the keyword."))?;
            let changes = crate::notify_modes::keyword_changes(
                &settings.ruleset().await,
                &keyword,
                crate::notify_modes::NotifyMode::Silent,
            );
            core.write_rule_changes(changes).await?;
            core.emit_notification_defaults(&settings).await;
            Ok(())
        })
    }

    pub fn remove_notification_keyword(&self, keyword: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let settings = core.push_settings()?;
            let _write = core.notification_rules().writes.lock().await;
            settings
                .remove_keyword(&keyword)
                .await
                .context(diddy_i18n::t!("Could not remove the keyword."))?;
            core.emit_notification_defaults(&settings).await;
            Ok(())
        })
    }

    pub(crate) fn push_settings(&self) -> Result<NotificationSettings> {
        self.notification_rules().get().context("not logged in")
    }

    async fn emit_notification_defaults(&self, settings: &NotificationSettings) {
        self.emit(CoreEvent::NotificationDefaults(
            read_defaults(settings).await,
        ));
    }

    /// Whether the user muted this room.
    pub(crate) async fn is_room_muted(&self, room_id: &RoomId) -> bool {
        let Some(settings) = self.notification_rules().get() else {
            return false;
        };
        let mode = settings
            .get_user_defined_room_notification_mode(room_id)
            .await;
        level_from_mode(mode) == NotificationLevel::Mute
    }

    /// Fills in each room's level from the push rules, reading from the
    /// per-session cache for rooms already resolved since the last rule change.
    pub(crate) async fn apply_notification_levels(&self, rooms: &mut [RoomSummary]) {
        let Some(settings) = self.notification_rules().get() else {
            return;
        };
        let generation = self.notification_rules().levels_generation();
        let mut misses = Vec::new();
        for room in rooms {
            if let Some(level) = self.notification_rules().cached_level(&room.id) {
                room.notification_level = level;
                continue;
            }
            let Ok(room_id) = RoomId::parse(&room.id) else {
                continue;
            };
            let mode = settings
                .get_user_defined_room_notification_mode(&room_id)
                .await;
            let level = level_from_mode(mode);
            room.notification_level = level;
            misses.push((room.id.clone(), level));
        }
        self.notification_rules().cache_levels(generation, misses);
    }

    /// Reports the defaults now and whenever sync brings new push rules, for
    /// example after a change on another device.
    pub(crate) async fn watch_notification_rules(self, client: Client) {
        let Some(settings) = self.notification_rules().get() else {
            return;
        };
        let mut changes = settings.subscribe_to_changes();
        self.emit_notification_defaults(&settings).await;
        while let Ok(()) | Err(RecvError::Lagged(_)) = changes.recv().await {
            self.notification_rules().invalidate_levels();
            self.emit_notification_defaults(&settings).await;
            // A changed rule is not a room update, so the list needs a push.
            self.emit_room_state(&client).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_map_to_push_rule_modes_and_back() {
        for level in NotificationLevel::ALL {
            assert_eq!(level_from_mode(mode_for_level(level)), level);
        }
        assert_eq!(mode_for_level(NotificationLevel::Default), None);
        assert_eq!(
            mode_for_level(NotificationLevel::MentionsOnly),
            Some(RoomNotificationMode::MentionsAndKeywordsOnly)
        );
        assert_eq!(
            mode_for_level(NotificationLevel::Mute),
            Some(RoomNotificationMode::Mute)
        );
    }

    #[test]
    fn a_default_needs_both_encryption_variants_to_agree() {
        use RoomNotificationMode::{AllMessages, MentionsAndKeywordsOnly};
        assert_eq!(
            combined_default(AllMessages, AllMessages),
            Some(NotificationLevel::AllMessages)
        );
        assert_eq!(
            combined_default(MentionsAndKeywordsOnly, MentionsAndKeywordsOnly),
            Some(NotificationLevel::MentionsOnly)
        );
        assert_eq!(combined_default(AllMessages, MentionsAndKeywordsOnly), None);
    }

    #[test]
    fn keywords_are_trimmed_and_checked() {
        assert_eq!(normalize_keyword("  deploy ").unwrap(), "deploy");
        assert_eq!(normalize_keyword("two words").unwrap(), "two words");
        for bad in ["", "   ", ".hidden", "a/b", "a\\b"] {
            assert!(normalize_keyword(bad).is_err(), "{bad:?}");
        }
    }
}
