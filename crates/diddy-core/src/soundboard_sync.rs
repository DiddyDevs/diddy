use std::collections::BTreeMap;

use anyhow::Result;
use matrix_sdk::Client;
use matrix_sdk::ruma::events::{AnyGlobalAccountDataEvent, AnyGlobalAccountDataEventContent};
use matrix_sdk::ruma::serde::Raw;
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::events::CoreEvent;
use crate::myinstants::is_sound_path;
use crate::saved_messages::{now_ms, timestamp};
use crate::service::{Core, CoreFuture};

pub const SOUNDBOARD_SYNC_TYPE: &str = "app.diddy.soundboard";
/// At most this many synced sounds, well under the 64 KB limit of an event.
const SOUND_LIMIT: usize = 200;
/// Removal markers older than this are dropped.
const REMOVED_KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// At most this many removal markers, the newest.
const REMOVED_LIMIT: usize = 100;
const NAME_MAX_CHARS: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedSound {
    /// Path of the sound file on MyInstants.
    pub path: String,
    pub name: String,
    pub added_ts_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RemovedSound {
    path: String,
    removed_ts_ms: u64,
}

/// The list as stored: sounds newest first, plus the removal markers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoundList {
    sounds: Vec<SyncedSound>,
    removed: Vec<RemovedSound>,
}

/// A clip of this device, with the id its library knows it by.
#[derive(Clone, Debug)]
pub struct LocalSound<Id> {
    pub id: Id,
    pub name: String,
    /// Its MyInstants path; `None` for own files.
    pub path: Option<String>,
}

/// What this device has to do so that its soundboard matches the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPlan<Id> {
    /// Clips imported before their source was kept, which have the name of a
    /// synced sound: they get its path.
    pub link: Vec<(Id, String)>,
    /// Clips removed on another device.
    pub remove: Vec<Id>,
    /// Sounds this device does not have yet.
    pub download: Vec<SyncedSound>,
}

/// Per path the newest "added" (with its name) and "removed" time seen.
#[derive(Default)]
struct Entries(BTreeMap<String, Entry>);

#[derive(Default)]
struct Entry {
    added: Option<(u64, String)>,
    removed: Option<u64>,
}

impl Entries {
    fn add(&mut self, path: &str, name: &str, ts: u64) {
        let name = clean_name(name);
        if !is_sound_path(path) || name.is_empty() {
            return;
        }
        let added = &mut self.0.entry(path.to_owned()).or_default().added;
        if added.as_ref().is_none_or(|(known, _)| ts > *known) {
            *added = Some((ts, name));
        }
    }

    fn remove(&mut self, path: &str, ts: u64) {
        if !is_sound_path(path) {
            return;
        }
        let removed = &mut self.0.entry(path.to_owned()).or_default().removed;
        *removed = (*removed).max(Some(ts));
    }

    fn add_list(&mut self, list: &SoundList) {
        for sound in &list.sounds {
            self.add(&sound.path, &sound.name, sound.added_ts_ms);
        }
        for marker in &list.removed {
            self.remove(&marker.path, marker.removed_ts_ms);
        }
    }

    fn build(self, now: u64) -> SoundList {
        let mut list = SoundList::default();
        for (path, Entry { added, removed }) in self.0 {
            match (added, removed) {
                (Some((added_ts_ms, name)), removed) if Some(added_ts_ms) > removed => {
                    list.sounds.push(SyncedSound {
                        path,
                        name,
                        added_ts_ms,
                    });
                }
                (_, Some(removed_ts_ms))
                    if now.saturating_sub(removed_ts_ms) <= REMOVED_KEEP_MS =>
                {
                    list.removed.push(RemovedSound {
                        path,
                        removed_ts_ms,
                    });
                }
                _ => {}
            }
        }
        // Newest first; ties by path.
        list.sounds.sort_by(|a, b| {
            b.added_ts_ms
                .cmp(&a.added_ts_ms)
                .then_with(|| a.path.cmp(&b.path))
        });
        list.removed.sort_by(|a, b| {
            b.removed_ts_ms
                .cmp(&a.removed_ts_ms)
                .then_with(|| a.path.cmp(&b.path))
        });
        list.sounds.truncate(SOUND_LIMIT);
        list.removed.truncate(REMOVED_LIMIT);
        list
    }
}

fn clean_name(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(NAME_MAX_CHARS).collect();
    name.trim_end().to_owned()
}

impl SoundList {
    /// Reads stored content (`Null` when there is none); anything malformed
    /// is skipped.
    pub fn from_content(raw: &Value, now: u64) -> Self {
        let mut entries = Entries::default();
        let items = |field: &str| {
            raw.get(field)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        };
        for item in items("sounds") {
            let text = |key: &str| item.get(key).and_then(Value::as_str);
            if let (Some(path), Some(name), Some(ts)) = (
                text("path"),
                text("name"),
                item.get("added_ts").and_then(timestamp),
            ) {
                entries.add(path, name, ts);
            }
        }
        for item in items("removed") {
            if let (Some(path), Some(ts)) = (
                item.get("path").and_then(Value::as_str),
                item.get("removed_ts").and_then(timestamp),
            ) {
                entries.remove(path, ts);
            }
        }
        entries.build(now)
    }

    /// The content to write: this list over `base` (what it was made from),
    /// so fields of newer formats or other clients survive.
    pub fn to_content(&self, base: &Value) -> Value {
        let mut content = base.as_object().cloned().unwrap_or_else(Map::new);
        let sounds: Vec<Value> = self
            .sounds
            .iter()
            .map(|s| json!({ "path": s.path, "name": s.name, "added_ts": s.added_ts_ms }))
            .collect();
        let removed: Vec<Value> = self
            .removed
            .iter()
            .map(|m| json!({ "path": m.path, "removed_ts": m.removed_ts_ms }))
            .collect();
        content.insert("version".into(), json!(1));
        content.insert("sounds".into(), Value::Array(sounds));
        content.insert("removed".into(), Value::Array(removed));
        Value::Object(content)
    }

    fn sound(&self, path: &str) -> Option<&SyncedSound> {
        self.sounds.iter().find(|sound| sound.path == path)
    }

    fn marker(&self, path: &str) -> Option<u64> {
        self.removed
            .iter()
            .find(|marker| marker.path == path)
            .map(|marker| marker.removed_ts_ms)
    }

    /// Whether the sound was removed and not added again since.
    pub fn is_removed(&self, path: &str) -> bool {
        self.marker(path).is_some()
    }

    /// Both lists together.
    fn merge(&self, other: &Self, now: u64) -> Self {
        let mut entries = Entries::default();
        entries.add_list(self);
        entries.add_list(other);
        entries.build(now)
    }

    /// Notes that the user added a sound: newer than an earlier removal even
    /// when this device's clock is behind the one that removed it.
    pub fn add(&mut self, path: &str, name: &str, now: u64) {
        let ts = self
            .marker(path)
            .map_or(now, |marker| now.max(marker.saturating_add(1)));
        let mut entries = Entries::default();
        entries.add_list(self);
        entries.add(path, name, ts);
        *self = entries.build(now);
    }

    /// Notes that the user removed a sound.
    pub fn remove(&mut self, path: &str, now: u64) {
        let ts = self
            .sound(path)
            .map_or(now, |sound| now.max(sound.added_ts_ms.saturating_add(1)));
        let mut entries = Entries::default();
        entries.add_list(self);
        entries.remove(path, ts);
        *self = entries.build(now);
    }

    /// The account's list with what this device changed: `changes` are the
    /// sounds the user added and removed here.
    pub fn with_changes(&self, changes: &Self, now: u64) -> Self {
        let mut next = self.clone();
        for sound in &changes.sounds {
            if next.sound(&sound.path).is_none() && next.sounds.len() < SOUND_LIMIT {
                next.add(&sound.path, &sound.name, sound.added_ts_ms.min(now));
            }
        }
        for marker in &changes.removed {
            if next.sound(&marker.path).is_some() {
                next.remove(&marker.path, marker.removed_ts_ms);
            }
        }
        // Rebuilt with the real time, which decides what has expired.
        next.merge(&Self::default(), now)
    }

    /// What the account should have, given what it has: with everything it had
    /// at the last sync (`known`), the `changes` made here since and the clips
    /// `local` it has never heard of.
    pub fn next(&self, known: &Self, changes: &Self, local: &[(String, String)], now: u64) -> Self {
        self.merge(known, now)
            .with_changes(changes, now)
            .with_unknown(local, now)
    }

    /// Adds the clips of this device the account has never heard of, such as
    /// those imported before there was a sync.
    pub fn with_unknown(&self, local: &[(String, String)], now: u64) -> Self {
        let mut next = self.clone();
        for (path, name) in local {
            let unknown = next.sound(path).is_none() && !next.is_removed(path);
            if unknown && next.sounds.len() < SOUND_LIMIT {
                let name = match clean_name(name) {
                    name if name.is_empty() => "sound".to_owned(),
                    name => name,
                };
                next.add(path, &name, now);
            }
        }
        next
    }

    /// The changes that are not among the `sent` ones: made while those were
    /// being written.
    pub fn without(&self, sent: &Self) -> Self {
        Self {
            sounds: self
                .sounds
                .iter()
                .filter(|sound| !sent.sounds.contains(sound))
                .cloned()
                .collect(),
            removed: self
                .removed
                .iter()
                .filter(|marker| !sent.removed.contains(marker))
                .cloned()
                .collect(),
        }
    }

    /// What a device with the clips `local` has to do.
    pub fn plan<Id: Copy + PartialEq>(&self, local: &[LocalSound<Id>]) -> SyncPlan<Id> {
        let mut link: Vec<(Id, String)> = Vec::new();
        let mut download = Vec::new();
        for sound in &self.sounds {
            if local
                .iter()
                .any(|clip| clip.path.as_ref() == Some(&sound.path))
            {
                continue;
            }
            let name = sound.name.to_lowercase();
            let same_name = || local.iter().filter(|clip| clip.name.to_lowercase() == name);
            let own_file = same_name()
                .find(|clip| clip.path.is_none() && !link.iter().any(|(id, _)| *id == clip.id));
            if let Some(clip) = own_file {
                link.push((clip.id, sound.path.clone()));
            } else if !same_name().any(|clip| clip.path.is_some()) {
                // The library has one clip per name, so a sound whose name
                // another one has cannot be added.
                download.push(sound.clone());
            }
        }
        let remove = local
            .iter()
            .filter(|clip| {
                clip.path
                    .as_deref()
                    .is_some_and(|path| self.is_removed(path))
            })
            .map(|clip| clip.id)
            .collect();
        SyncPlan {
            link,
            remove,
            download,
        }
    }
}

/// Whether this run downloads the `missing` sound (one of the account this
/// device does not have, see [`SyncPlan::download`]). With `automatic` always:
/// this device contacts MyInstants on its own. Without, only if the user asked
/// for it (`requested`, MyInstants paths). Ask before each download, with the
/// switch as it is then: a long list takes a while.
pub fn download_wanted(missing: &SyncedSound, automatic: bool, requested: &[String]) -> bool {
    automatic || requested.contains(&missing.path)
}

/// What the device remembers about the sync, stored next to the library.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncFile {
    /// The account the library syncs with.
    pub owner: Option<String>,
    /// Changes made here that the account has not got yet.
    pub pending: SoundList,
    /// The account's list after the last sync. Another device that read the
    /// account before our write and wrote after it takes our change back:
    /// the next sync puts it in again from here.
    pub known: SoundList,
}

impl SyncFile {
    /// An unreadable file is an empty one.
    pub fn decode(json: &str, now: u64) -> Self {
        let value: Value = serde_json::from_str(json).unwrap_or_default();
        Self {
            owner: value
                .get("owner")
                .and_then(Value::as_str)
                .map(str::to_owned),
            pending: SoundList::from_content(value.get("pending").unwrap_or(&Value::Null), now),
            known: SoundList::from_content(value.get("known").unwrap_or(&Value::Null), now),
        }
    }

    pub fn encode(&self) -> String {
        json!({
            "owner": self.owner,
            "pending": self.pending.to_content(&Value::Null),
            "known": self.known.to_content(&Value::Null),
        })
        .to_string()
    }

    /// The library syncs with the account `owner` from now on, of which this
    /// device knows nothing yet.
    pub fn follow(&mut self, owner: String) {
        self.owner = Some(owner);
        self.known = SoundList::default();
    }

    /// The account has the changes `sent`, and its list is `account`.
    pub fn synced(&mut self, sent: &SoundList, account: &SoundList) {
        self.pending = self.pending.without(sent);
        self.known = account.clone();
    }
}

/// Whether the library syncs with the account `me`. There is one library for
/// all accounts of the app, so it syncs with one of them only: otherwise one
/// account's sounds would end up in another's. That is the first to sync, and
/// another one only once it is no longer signed in here.
pub fn syncs_with(owner: Option<&str>, me: &str, signed_in: &[String]) -> bool {
    owner.is_none_or(|owner| owner == me || !signed_in.iter().any(|user| user == owner))
}

/// One read-change-write at a time.
static WRITES: Mutex<()> = Mutex::const_new(());

/// The newest list on the server; `Null` when there is none. A network error
/// stays an error: never overwrite server data after one.
async fn fetch(client: &Client) -> Result<Value> {
    let raw = client
        .account()
        .fetch_account_data(SOUNDBOARD_SYNC_TYPE.into())
        .await
        .map_err(crate::tasks::error)?;
    Ok(match raw {
        Some(raw) => raw.deserialize_as_unchecked()?,
        None => Value::Null,
    })
}

async fn write(client: &Client, content: &Value) -> Result<()> {
    let raw: Raw<AnyGlobalAccountDataEventContent> = Raw::new(content)?.cast_unchecked();
    client
        .account()
        .set_account_data_raw(SOUNDBOARD_SYNC_TYPE.into(), raw)
        .await
        .map_err(crate::tasks::error)?;
    Ok(())
}

/// Reports every change of the list that sync brings.
pub(crate) fn watch(client: &Client, events: async_channel::Sender<CoreEvent>) {
    client.add_event_handler(move |event: Raw<AnyGlobalAccountDataEvent>| {
        let events = events.clone();
        async move {
            let kind = event.get_field::<String>("type").ok().flatten();
            if kind.as_deref() == Some(SOUNDBOARD_SYNC_TYPE) {
                let _ = events.try_send(CoreEvent::SoundboardChanged);
            }
        }
    });
}

impl Core {
    /// Writes this device's `changes`, what the account lost of `known`
    /// ([`SyncFile::known`]) and the clips the account does not know (`local`:
    /// path and name) and returns the account's list afterwards. If another
    /// device wrote in between, the merge is written once more.
    pub fn sync_soundboard(
        &self,
        known: SoundList,
        changes: SoundList,
        local: Vec<(String, String)>,
    ) -> CoreFuture<SoundList> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let _guard = WRITES.lock().await;
            let remote = fetch(&client).await?;
            let now = now_ms();
            let base = SoundList::from_content(&remote, now);
            let next = base.next(&known, &changes, &local, now);
            if next == base {
                return Ok(next);
            }
            write(&client, &next.to_content(&remote)).await?;
            let after = fetch(&client).await?;
            let now = now_ms();
            let stored = SoundList::from_content(&after, now);
            let merged = stored.merge(&next, now);
            if merged != stored {
                write(&client, &merged.to_content(&after)).await?;
            }
            Ok(merged)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000_000;
    const DAY: u64 = 24 * 60 * 60 * 1000;

    fn path(name: &str) -> String {
        format!("/media/sounds/{name}.mp3")
    }

    fn sound(name: &str, ts: u64) -> SyncedSound {
        SyncedSound {
            path: path(name),
            name: name.into(),
            added_ts_ms: ts,
        }
    }

    fn marker(name: &str, ts: u64) -> RemovedSound {
        RemovedSound {
            path: path(name),
            removed_ts_ms: ts,
        }
    }

    fn list(sounds: &[SyncedSound], removed: &[RemovedSound]) -> SoundList {
        SoundList {
            sounds: sounds.to_vec(),
            removed: removed.to_vec(),
        }
    }

    #[test]
    fn a_stored_time_at_the_maximum_does_not_overflow() {
        let mut marked = list(&[], &[marker("a", u64::MAX)]);
        marked.add(&path("a"), "a", NOW);
        let mut added = list(&[sound("a", u64::MAX)], &[]);
        added.remove(&path("a"), NOW);
    }

    #[test]
    fn without_the_opt_in_only_requested_sounds_are_downloaded() {
        let (a, b) = (sound("a", 2), sound("b", 1));
        let requested = [path("b"), path("gone")];
        // Off (the default): only what was asked for.
        assert!(!download_wanted(&a, false, &[]));
        assert!(!download_wanted(&a, false, &requested));
        assert!(download_wanted(&b, false, &requested));
        // On: everything missing, whatever was asked.
        assert!(download_wanted(&a, true, &[]));
        assert!(download_wanted(&a, true, &requested));
    }

    #[test]
    fn turning_the_opt_in_off_stops_the_downloads_still_to_come() {
        let missing = [sound("a", 3), sound("b", 2), sound("c", 1)];
        let requested = [path("c")];
        // Turned off after the first download.
        let mut switch = [true, false, false].into_iter();
        let downloaded: Vec<_> = missing
            .iter()
            .filter(|sound| download_wanted(sound, switch.next().unwrap(), &requested))
            .collect();
        assert_eq!(downloaded, [&missing[0], &missing[2]]);
    }

    #[test]
    fn reads_the_previous_clients_content_and_writes_it_back() {
        let content = json!({
            "version": 1,
            "sounds": [
                { "path": path("a"), "name": "a", "added_ts": NOW - 10 },
                { "path": path("b"), "name": "b", "added_ts": NOW },
            ],
            "removed": [{ "path": path("c"), "removed_ts": NOW - DAY }],
            "app.diddy.future": true,
        });
        let read = SoundList::from_content(&content, NOW);
        assert_eq!(
            read,
            list(
                &[sound("b", NOW), sound("a", NOW - 10)],
                &[marker("c", NOW - DAY)]
            )
        );
        let written = read.to_content(&content);
        assert_eq!(written["app.diddy.future"], json!(true));
        assert_eq!(SoundList::from_content(&written, NOW), read);
    }

    #[test]
    fn only_sounds_of_the_site_are_read() {
        let content = json!({ "sounds": [
            { "path": "https://example.org/a.mp3", "name": "a", "added_ts": 1 },
            { "path": "/media/sounds/../../etc", "name": "a", "added_ts": 1 },
            { "path": path("a"), "name": "  ", "added_ts": 1 },
            { "path": path("a"), "name": "a" },
            { "path": path("b"), "name": format!("  {}  ", "x".repeat(60)), "added_ts": 1 },
            "nonsense",
        ], "removed": 4 });
        let read = SoundList::from_content(&content, NOW);
        assert_eq!(read.sounds.len(), 1);
        assert_eq!(read.sounds[0].name, "x".repeat(NAME_MAX_CHARS));
        assert_eq!(
            SoundList::from_content(&Value::Null, NOW),
            SoundList::default()
        );
    }

    #[test]
    fn the_newer_of_added_and_removed_wins_and_markers_last_thirty_days() {
        let a = list(
            &[sound("a", 10), sound("b", NOW)],
            &[marker("c", NOW - 31 * DAY), marker("d", NOW - 29 * DAY)],
        );
        let b = list(&[], &[marker("a", NOW - DAY), marker("b", NOW - DAY)]);
        assert_eq!(
            a.merge(&b, NOW),
            list(
                &[sound("b", NOW)],
                &[marker("a", NOW - DAY), marker("d", NOW - 29 * DAY)]
            )
        );
    }

    #[test]
    fn the_list_is_limited() {
        let many: Vec<_> = (0..SOUND_LIMIT + 5)
            .map(|i| sound(&format!("{i:03}"), i as u64))
            .collect();
        let full = list(&many, &[]).merge(&SoundList::default(), NOW);
        assert_eq!(full.sounds.len(), SOUND_LIMIT);
        assert_eq!(full.sounds[0].added_ts_ms, 204);
        // A full list takes no more.
        let next = full.with_unknown(&[(path("new"), "new".into())], NOW);
        assert_eq!(next, full);
        let mut changes = SoundList::default();
        changes.add(&path("new"), "new", NOW);
        assert_eq!(full.with_changes(&changes, NOW), full);
    }

    #[test]
    fn changes_made_here_reach_the_account() {
        let mut changes = SoundList::default();
        changes.add(&path("new"), "new", NOW - 5);
        changes.remove(&path("old"), NOW - 4);
        let account = list(&[sound("old", NOW - 100), sound("kept", 7)], &[]);
        assert_eq!(
            account.with_changes(&changes, NOW),
            list(
                &[sound("new", NOW - 5), sound("kept", 7)],
                &[marker("old", NOW - 4)]
            )
        );
    }

    #[test]
    fn changes_beat_the_account_even_with_a_slow_clock() {
        // Another device's clock is ahead of ours.
        let account = list(&[sound("a", NOW + 1000)], &[marker("b", NOW + 1000)]);
        let mut changes = SoundList::default();
        changes.remove(&path("a"), NOW);
        changes.add(&path("b"), "b", NOW);
        assert_eq!(
            account.with_changes(&changes, NOW),
            list(&[sound("b", NOW + 1001)], &[marker("a", NOW + 1001)])
        );
    }

    #[test]
    fn deleting_and_importing_again_offline_keeps_the_last_word() {
        let mut changes = SoundList::default();
        changes.add(&path("a"), "a", NOW);
        changes.remove(&path("a"), NOW);
        assert!(changes.is_removed(&path("a")));
        changes.add(&path("a"), "a", NOW);
        assert_eq!(changes, list(&[sound("a", NOW + 2)], &[]));
    }

    #[test]
    fn only_clips_the_account_never_saw_are_published() {
        let account = list(&[sound("known", 5)], &[marker("gone", NOW)]);
        let local = [
            (path("known"), "other name".to_owned()),
            (path("gone"), "gone".to_owned()),
            (path("mine"), "mine".to_owned()),
        ];
        assert_eq!(
            account.with_unknown(&local, NOW),
            list(
                &[sound("mine", NOW), sound("known", 5)],
                &[marker("gone", NOW)]
            )
        );
    }

    #[test]
    fn what_was_sent_is_no_longer_pending() {
        let mut pending = SoundList::default();
        pending.add(&path("a"), "a", NOW);
        let sent = pending.clone();
        assert_eq!(pending.without(&sent), SoundList::default());
        // Deleted while "added" was on its way: that still has to be sent.
        pending.remove(&path("a"), NOW);
        assert_eq!(pending.without(&sent), pending);
    }

    #[test]
    fn the_plan_links_removes_and_downloads() {
        let account = list(
            &[sound("have", 3), sound("Bell", 2), sound("missing", 1)],
            &[marker("gone", NOW)],
        );
        let clip = |id: u8, name: &str, path: Option<String>| LocalSound {
            id,
            name: name.into(),
            path,
        };
        let local = [
            clip(1, "anything", Some(path("have"))),
            clip(2, "bell", None),
            clip(3, "bell", None),
            clip(4, "gone", Some(path("gone"))),
            clip(5, "own file", None),
        ];
        assert_eq!(
            account.plan(&local),
            SyncPlan {
                link: vec![(2, path("Bell"))],
                remove: vec![4],
                download: vec![sound("missing", 1)],
            }
        );
    }

    #[test]
    fn a_name_taken_by_another_sound_is_not_downloaded_again() {
        let account = list(&[sound("bell", 1)], &[]);
        let local = [LocalSound {
            id: 1,
            name: "Bell".into(),
            path: Some(path("other-bell")),
        }];
        assert!(account.plan(&local).download.is_empty());
    }

    /// Another device read the account before our removal arrived and wrote
    /// its own change after it.
    #[test]
    fn a_removal_the_account_lost_is_made_again() {
        let account = list(&[sound("a", 10)], &[]);
        let mut file = SyncFile::default();
        file.pending.remove(&path("a"), NOW);
        let sent = file.pending.clone();
        let written = account.next(&file.known, &sent, &[], NOW);
        file.synced(&sent, &written);
        assert_eq!(file.pending, SoundList::default());

        let overwritten = list(&[sound("a", 10), sound("b", NOW)], &[]);
        let next = overwritten.next(&file.known, &file.pending, &[], NOW);
        assert_eq!(next, list(&[sound("b", NOW)], &[marker("a", NOW)]));
    }

    #[test]
    fn another_account_gets_nothing_of_the_last_one() {
        let mut file = SyncFile {
            known: list(&[sound("a", 10)], &[]),
            ..SyncFile::default()
        };
        file.follow("@b:x".into());
        assert_eq!(file.owner.as_deref(), Some("@b:x"));
        assert_eq!(file.known, SoundList::default());
    }

    #[test]
    fn the_sync_file_survives_a_round_trip() {
        let mut file = SyncFile {
            owner: Some("@a:x".into()),
            ..SyncFile::default()
        };
        file.pending.remove(&path("a"), NOW);
        file.known.add(&path("b"), "b", NOW);
        assert_eq!(SyncFile::decode(&file.encode(), NOW), file);
        assert_eq!(SyncFile::decode("garbage", NOW), SyncFile::default());
    }

    #[test]
    fn the_library_syncs_with_one_account() {
        let signed_in = ["@a:x".to_owned(), "@b:x".to_owned()];
        assert!(syncs_with(None, "@b:x", &signed_in));
        assert!(syncs_with(Some("@a:x"), "@a:x", &signed_in));
        assert!(!syncs_with(Some("@a:x"), "@b:x", &signed_in));
        assert!(syncs_with(Some("@gone:x"), "@b:x", &signed_in));
    }
}

#[cfg(test)]
mod spec;
