use std::collections::BTreeMap;

use anyhow::{Context as _, ensure};
use matrix_sdk::Client;
use matrix_sdk::ruma::events::{AnyGlobalAccountDataEvent, AnyGlobalAccountDataEventContent};
use matrix_sdk::ruma::serde::Raw;
use serde_json::{Map, Value, json};

use crate::events::CoreEvent;
use crate::service::{Core, CoreFuture};
use crate::settings::Settings;

mod previous;

pub const SETTINGS_SYNC_TYPE: &str = "app.diddy.settings";

/// The shared settings, by their key in `settings.json`.
pub const SYNCED_KEYS: [&str; 24] = [
    // Theme
    "theme_mode",
    "theme",
    "light_theme",
    "dark_theme",
    "accent",
    "own_accent",
    "monochrome_mode",
    "direct_messages_in_spaces",
    // Message layout
    "message_layout",
    "message_spacing",
    "reply_swipe",
    "legacy_username_color",
    // Editor
    "enter_for_newline",
    "markdown_formatting",
    "emoji_skin_tone",
    // Timeline
    "hide_membership_events",
    "hide_profile_events",
    "show_hidden_events",
    "media_auto_load",
    "url_preview",
    "url_preview_encrypted",
    "member_sort",
    // Date
    "hour24_clock",
    "date_format",
];

const TEXT_MAX_CHARS: usize = 200;

/// Settings by key.
pub type Values = Map<String, Value>;
/// When each setting was last changed, in ms since the Unix epoch.
pub type Stamps = BTreeMap<String, u64>;

pub fn is_synced(key: &str) -> bool {
    SYNCED_KEYS.contains(&key)
}

/// Only plain values: a broken or hostile event cannot bring in objects.
fn is_plain(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        Value::String(s) => s.chars().count() <= TEXT_MAX_CHARS,
        _ => false,
    }
}

/// The shared settings of `settings`.
pub fn synced_values(settings: &Settings) -> Values {
    let Ok(Value::Object(all)) = serde_json::to_value(settings) else {
        return Values::new();
    };
    all.into_iter().filter(|(key, _)| is_synced(key)).collect()
}

/// `settings` with `values` taken over. A value this version cannot store as
/// it is (wrong kind, an unknown theme mode) is skipped, so a setting never
/// falls back to its default because another device is newer.
pub fn apply_values(settings: &Settings, values: &Values) -> Settings {
    let Ok(Value::Object(mut all)) = serde_json::to_value(settings) else {
        return settings.clone();
    };
    for (key, value) in values {
        if !is_synced(key) || !is_plain(value) {
            continue;
        }
        let mut next = all.clone();
        next.insert(key.clone(), value.clone());
        let Ok(parsed) = serde_json::from_value::<Settings>(Value::Object(next)) else {
            continue;
        };
        let Ok(Value::Object(stored)) = serde_json::to_value(&parsed) else {
            continue;
        };
        if stored.get(key) == Some(value) {
            all = stored;
        }
    }
    serde_json::from_value(Value::Object(all)).unwrap_or_else(|_| settings.clone())
}

/// The usable part of the account's content: synced keys with a plain value
/// and a positive stamp, and what the previous client changed later.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shared {
    pub values: Values,
    pub at: Stamps,
}

impl Shared {
    /// Reads stored content (`Null` when there is none).
    pub fn from_content(content: &Value) -> Self {
        let mut shared = Self::default();
        let (Some(values), Some(at)) = (
            content.get("values").and_then(Value::as_object),
            content.get("at").and_then(Value::as_object),
        ) else {
            return shared;
        };
        for (key, value) in values {
            let ts = at.get(key).and_then(stamp);
            if let Some(ts) = ts.filter(|_| is_synced(key) && is_plain(value)) {
                shared.values.insert(key.clone(), value.clone());
                shared.at.insert(key.clone(), ts);
            }
        }
        previous::read(values, at, &mut shared);
        shared
    }
}

fn stamp(value: &Value) -> Option<u64> {
    let ts = value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|f| f.is_finite() && *f >= 1.0)
            .map(|f| f as u64)
    })?;
    (ts > 0).then_some(ts)
}

/// Stamps for a device that never shared on this account: what differs from
/// the default counts as an old change (time 1), so a device that already
/// shared wins once and what only this device changed is still shared.
pub fn initial_stamps(values: &Values, defaults: &Values) -> Stamps {
    SYNCED_KEYS
        .iter()
        .filter(|key| {
            values
                .get(**key)
                .is_some_and(|v| defaults.get(**key) != Some(v))
        })
        .map(|key| ((*key).to_owned(), 1))
        .collect()
}

/// Stamps after a change here from `before` to `after`: newer than the last
/// change even when this device's clock is behind.
pub fn stamp_changes(before: &Values, after: &Values, at: &Stamps, now: u64) -> Stamps {
    let mut next = at.clone();
    for key in SYNCED_KEYS {
        if before.get(key) != after.get(key) {
            let last = at.get(key).copied().unwrap_or(0);
            next.insert(key.to_owned(), now.max(last.saturating_add(1)));
        }
    }
    next
}

/// What a merge decided.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Merge {
    /// Values from the account this device takes over.
    pub apply: Values,
    /// This device's stamps afterwards.
    pub at: Stamps,
    /// The content to write when this device knows something newer.
    pub write: Option<Value>,
}

/// Joins this device's settings (`local`, changed at `local_at`) with the
/// account's `content` (`Null` when there is none). The newer change wins, and
/// of two with the same stamp the account's: the one thing all devices see.
pub fn merge(local: &Values, local_at: &Stamps, content: &Value) -> Merge {
    let remote = Shared::from_content(content);
    let mut out = content.as_object().cloned().unwrap_or_default();
    let mut values = out
        .get("values")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut at = out
        .get("at")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut merge = Merge {
        at: local_at.clone(),
        ..Merge::default()
    };
    let mut changed = false;
    for key in SYNCED_KEYS {
        let mine = local_at.get(key).copied().unwrap_or(0);
        let theirs = remote.at.get(key).copied().unwrap_or(0);
        if theirs > 0 && theirs >= mine {
            let value = &remote.values[key];
            if local.get(key) != Some(value) {
                merge.apply.insert(key.to_owned(), value.clone());
            }
            merge.at.insert(key.to_owned(), theirs);
        } else if mine > theirs
            && let Some(value) = local.get(key).filter(|v| is_plain(v))
        {
            values.insert(key.to_owned(), value.clone());
            at.insert(key.to_owned(), json!(mine));
            changed = true;
        }
    }
    if changed {
        out.insert("v".into(), json!(1));
        out.insert("values".into(), Value::Object(values));
        out.insert("at".into(), Value::Object(at));
        merge.write = Some(Value::Object(out));
    }
    merge
}

/// This device's stamps per account (`settings-sync.json` next to the
/// settings).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StampFile(BTreeMap<String, Stamps>);

impl StampFile {
    pub const FILE_NAME: &'static str = "settings-sync.json";

    /// An unreadable file is an empty one.
    pub fn decode(json: &str) -> Self {
        Self(serde_json::from_str(json).unwrap_or_default())
    }

    pub fn encode(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_default()
    }

    /// The stamps of `user_id`, if it ever shared here.
    pub fn get(&self, user_id: &str) -> Option<&Stamps> {
        self.0.get(user_id)
    }

    pub fn set(&mut self, user_id: &str, at: Stamps) {
        self.0.insert(user_id.to_owned(), at);
    }
}

/// Reports every change of the shared settings that sync brings.
pub(crate) fn watch(client: &Client, events: async_channel::Sender<CoreEvent>) {
    client.add_event_handler(move |event: Raw<AnyGlobalAccountDataEvent>| {
        let events = events.clone();
        async move {
            let kind = event.get_field::<String>("type").ok().flatten();
            let change = match kind.as_deref() {
                Some(SETTINGS_SYNC_TYPE) => CoreEvent::SyncedSettingsChanged,
                Some(crate::soundboard_sync::SOUNDBOARD_SYNC_TYPE) => CoreEvent::SoundboardChanged,
                _ => return,
            };
            let _ = events.try_send(change);
        }
    });
}

impl Core {
    /// Stores the shared settings in account data (#85). `json` is the whole
    /// content, as [`merge`] builds it.
    pub fn push_synced_settings(&self, json: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let content: Value =
                serde_json::from_str(&json).context("the shared settings are not JSON")?;
            ensure!(content.is_object(), "the shared settings are not an object");
            let client = core.client().await?;
            let raw: Raw<AnyGlobalAccountDataEventContent> = Raw::new(&content)?.cast_unchecked();
            client
                .account()
                .set_account_data_raw(SETTINGS_SYNC_TYPE.into(), raw)
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// The shared settings of the account as JSON, if any (#85). Asks the
    /// server; a network error stays an error, so nothing is overwritten
    /// after one.
    pub fn pull_synced_settings(&self) -> CoreFuture<Option<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let raw = client
                .account()
                .fetch_account_data(SETTINGS_SYNC_TYPE.into())
                .await
                .map_err(crate::tasks::error)?;
            Ok(raw.map(|raw| raw.json().get().to_owned()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MessageLayout;

    const NOW: u64 = 1_700_000_000_000;

    fn values(pairs: Value) -> Values {
        pairs.as_object().cloned().unwrap()
    }

    fn stamps(pairs: &[(&str, u64)]) -> Stamps {
        pairs.iter().map(|(k, t)| ((*k).to_owned(), *t)).collect()
    }

    #[test]
    fn encrypted_room_previews_are_on_unless_turned_off_explicitly() {
        // A fresh install and an account that never set it have it on.
        assert!(Settings::default().url_preview_encrypted);
        let unrelated = values(json!({ "hour24_clock": true }));
        assert!(apply_values(&Settings::default(), &unrelated).url_preview_encrypted);
        // An explicit off from another device is taken over (and stays off).
        let off = values(json!({ "url_preview_encrypted": false }));
        let taken = apply_values(&Settings::default(), &off);
        assert!(!taken.url_preview_encrypted);
        assert!(taken.url_preview, "the general switch is separate");
        assert!(!apply_values(&taken, &unrelated).url_preview_encrypted);
        // An explicit on turns it back on.
        let on = values(json!({ "url_preview_encrypted": true }));
        assert!(apply_values(&taken, &on).url_preview_encrypted);
        // What a device with it off shares is that off.
        assert_eq!(synced_values(&taken)["url_preview_encrypted"], json!(false));
    }

    #[test]
    fn own_accent_syncs_independently_of_the_custom_theme() {
        let local = Settings::default();
        let other = Settings {
            accent: crate::settings::Accent::Own,
            own_accent: "#FADF88".into(),
            ..local.clone()
        };
        let shared = synced_values(&other);
        assert_eq!(shared["accent"], "own");
        assert_eq!(apply_values(&local, &shared), other);
        assert_eq!(
            apply_values(&other, &values(json!({"accent":"future"}))),
            other
        );
    }

    #[test]
    fn every_synced_key_is_a_setting() {
        let all = serde_json::to_value(Settings::default()).unwrap();
        for key in SYNCED_KEYS {
            assert!(all.get(key).is_some_and(is_plain), "{key}");
        }
        assert_eq!(synced_values(&Settings::default()).len(), SYNCED_KEYS.len());
    }

    #[test]
    fn zoom_notifications_and_the_switch_stay_on_the_device() {
        let shared = synced_values(&Settings::default());
        for key in [
            "font_scale",
            "show_notifications",
            "browser_alerts_asked",
            "stay_connected",
            "notification_content",
            "notification_sounds",
            "sync_settings",
            "check_updates_at_start",
            "background_file",
            "blur_behind_window",
            "share_system_sound",
            "share_smooth",
        ] {
            assert!(!shared.contains_key(key), "{key}");
        }
    }

    #[test]
    fn applies_good_values_and_skips_bad_ones() {
        let settings = Settings::default();
        let next = apply_values(
            &settings,
            &values(json!({
                "message_layout": "bubble",
                "hour24_clock": "yes",
                "theme_mode": "sepia",
                "font_scale": 150,
                "date_format": "YYYY-MM-DD",
            })),
        );
        assert_eq!(next.message_layout, MessageLayout::Bubble);
        assert_eq!(next.hour24_clock, settings.hour24_clock);
        assert_eq!(next.theme_mode, settings.theme_mode);
        assert_eq!(next.font_scale, settings.font_scale);
        assert_eq!(next.date_format, "YYYY-MM-DD");
    }

    #[test]
    fn reads_only_synced_plain_values_with_a_stamp() {
        let content = json!({
            "v": 1,
            "values": {
                "hour24_clock": true,
                "message_layout": { "evil": 1 },
                "font_scale": 120,
                "date_format": "x".repeat(201),
                "theme": "light",
                "accent": "pink",
            },
            "at": {
                "hour24_clock": NOW,
                "message_layout": NOW,
                "font_scale": NOW,
                "date_format": NOW,
                "theme": 0,
                "accent": 1700000000000.5,
            },
        });
        let shared = Shared::from_content(&content);
        assert_eq!(
            shared.values,
            values(json!({ "hour24_clock": true, "accent": "pink" }))
        );
        assert_eq!(shared.at, stamps(&[("hour24_clock", NOW), ("accent", NOW)]));
        assert_eq!(Shared::from_content(&Value::Null), Shared::default());
    }

    #[test]
    fn a_first_share_stamps_only_what_differs_from_the_default() {
        let defaults = synced_values(&Settings::default());
        let mut mine = defaults.clone();
        mine.insert("hour24_clock".into(), json!(true));
        assert_eq!(
            initial_stamps(&mine, &defaults),
            stamps(&[("hour24_clock", 1)])
        );
    }

    #[test]
    fn a_change_here_is_stamped_after_the_last_one() {
        let before = values(json!({ "hour24_clock": false, "theme": "dark" }));
        let after = values(json!({ "hour24_clock": true, "theme": "dark" }));
        let at = stamps(&[("hour24_clock", NOW + 50), ("theme", 7)]);
        assert_eq!(
            stamp_changes(&before, &after, &at, NOW),
            stamps(&[("hour24_clock", NOW + 51), ("theme", 7)])
        );
        assert_eq!(stamp_changes(&after, &after, &at, NOW), at);
    }

    #[test]
    fn a_stamp_at_the_maximum_does_not_overflow() {
        let before = values(json!({ "hour24_clock": false }));
        let after = values(json!({ "hour24_clock": true }));
        let at = stamps(&[("hour24_clock", u64::MAX)]);
        assert_eq!(stamp_changes(&before, &after, &at, NOW), at);
    }

    #[test]
    fn the_newer_change_wins_per_setting() {
        let local = values(json!({ "hour24_clock": true, "theme": "dark" }));
        let local_at = stamps(&[("hour24_clock", NOW + 10), ("theme", NOW)]);
        let content = json!({
            "v": 1,
            "values": { "hour24_clock": false, "theme": "light", "app.other": "kept" },
            "at": { "hour24_clock": NOW, "theme": NOW + 10, "app.other": NOW },
            "future": true,
        });
        let merge = merge(&local, &local_at, &content);
        assert_eq!(merge.apply, values(json!({ "theme": "light" })));
        assert_eq!(
            merge.at,
            stamps(&[("hour24_clock", NOW + 10), ("theme", NOW + 10)])
        );
        let write = merge.write.unwrap();
        assert_eq!(write["values"]["hour24_clock"], json!(true));
        assert_eq!(write["at"]["hour24_clock"], json!(NOW + 10));
        assert_eq!(write["values"]["theme"], json!("light"));
        assert_eq!(write["values"]["app.other"], json!("kept"));
        assert_eq!(write["future"], json!(true));
    }

    /// Two devices that were set up differently before their first share both
    /// have the stamp 1.
    #[test]
    fn of_two_changes_with_the_same_stamp_the_accounts_wins() {
        let content = json!({
            "values": { "hour24_clock": true, "date_format": "YYYY-MM-DD" },
            "at": { "hour24_clock": 1, "date_format": 1 },
        });
        let local = values(json!({ "hour24_clock": false, "date_format": "YYYY-MM-DD" }));
        let at = stamps(&[("hour24_clock", 1), ("date_format", 1)]);
        let merge = merge(&local, &at, &content);
        assert_eq!(merge.apply, values(json!({ "hour24_clock": true })));
        assert_eq!((merge.at, merge.write), (at, None));
    }

    #[test]
    fn nothing_is_written_when_the_account_is_up_to_date() {
        let local = values(json!({ "hour24_clock": true }));
        let at = stamps(&[("hour24_clock", NOW)]);
        let content = json!({
            "v": 1,
            "values": { "hour24_clock": true },
            "at": { "hour24_clock": NOW },
        });
        let merge = merge(&local, &at, &content);
        assert_eq!(
            merge,
            Merge {
                at,
                ..Merge::default()
            }
        );
    }

    #[test]
    fn the_first_device_writes_an_empty_account() {
        let local = values(json!({ "hour24_clock": true, "theme": "dark" }));
        let at = stamps(&[("hour24_clock", 1)]);
        let merge = merge(&local, &at, &Value::Null);
        assert!(merge.apply.is_empty());
        assert_eq!(
            merge.write,
            Some(json!({
                "v": 1,
                "values": { "hour24_clock": true },
                "at": { "hour24_clock": 1 },
            }))
        );
    }

    #[test]
    fn stamp_files_keep_each_account() {
        let mut file = StampFile::decode("not json");
        assert_eq!(file, StampFile::default());
        file.set("@a:x", stamps(&[("theme", 5)]));
        file.set("@b:x", stamps(&[("hour24_clock", 6)]));
        let read = StampFile::decode(&file.encode());
        assert_eq!(read.get("@a:x"), Some(&stamps(&[("theme", 5)])));
        assert_eq!(read.get("@c:x"), None);
    }
}

#[cfg(test)]
mod spec;
