//! Saved messages (bookmarks), shared with the previous client.
//!
//! The list lives in the global account data event `app.diddy.saved_messages`
//! in exactly the previous client's format (`cinny/src/app/utils/savedMessages.ts`,
//! and `SavedMessagesLogic.swift` on iOS), so every Diddy shows the same list:
//!
//! ```json
//! { "version": 1,
//!   "saved":   [{ "room_id": "!r", "event_id": "$e", "saved_ts": 1700000000000 }],
//!   "removed": [{ "room_id": "!r", "event_id": "$f", "removed_ts": 1700000000000 }] }
//! ```
//!
//! Account data is not encrypted, so it holds only where a message is and when
//! it was saved, never what it says. Two devices can change the list at the
//! same time: each reads the newest list from the server before writing and
//! merges; a removal leaves a marker (`removed`) for a while so a merge does
//! not bring the message back. Per message the newer of "saved" and "removed"
//! wins. Fields this client does not know are kept when it rewrites the event.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use matrix_sdk::Client;
use matrix_sdk::ruma::{events::AnyGlobalAccountDataEventContent, serde::Raw};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::service::{Core, CoreFuture};

pub const SAVED_MESSAGES_TYPE: &str = "app.diddy.saved_messages";
/// At most this many saved messages (300 plus the markers stay well under the
/// 64 KB event limit); saving one more fails until some are removed.
pub const SAVED_MESSAGES_LIMIT: usize = 300;
/// Removal markers older than this are dropped.
const REMOVED_KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// At most this many removal markers, the newest.
const REMOVED_LIMIT: usize = 100;
const MAX_ID_CHARS: usize = 255;

/// One saved message. The view loads the message itself by id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedMessage {
    pub room_id: String,
    pub event_id: String,
    /// When it was saved, milliseconds since the epoch.
    pub saved_ts_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RemovedMessage {
    room_id: String,
    event_id: String,
    removed_ts_ms: u64,
}

/// The list as stored: saved newest first, plus the removal markers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SavedList {
    saved: Vec<SavedMessage>,
    removed: Vec<RemovedMessage>,
}

impl SavedList {
    fn is_saved(&self, room_id: &str, event_id: &str) -> bool {
        self.saved
            .iter()
            .any(|item| item.room_id == room_id && item.event_id == event_id)
    }
}

/// Per message the newest "saved" and "removed" time seen in any input.
#[derive(Default)]
struct Entries(BTreeMap<(String, String), (Option<u64>, Option<u64>)>);

#[derive(Clone, Copy)]
enum Mark {
    Saved,
    Removed,
}

impl Entries {
    fn add(&mut self, room_id: &str, event_id: &str, mark: Mark, ts: u64) {
        if !is_id(room_id, '!') || !is_id(event_id, '$') {
            return;
        }
        let entry = self
            .0
            .entry((room_id.to_owned(), event_id.to_owned()))
            .or_default();
        let slot = match mark {
            Mark::Saved => &mut entry.0,
            Mark::Removed => &mut entry.1,
        };
        *slot = (*slot).max(Some(ts));
    }

    /// Stored content; anything malformed is skipped.
    fn add_content(&mut self, raw: &Value) {
        for (field, ts_field, mark) in [
            ("saved", "saved_ts", Mark::Saved),
            ("removed", "removed_ts", Mark::Removed),
        ] {
            let Some(items) = raw.get(field).and_then(Value::as_array) else {
                continue;
            };
            for item in items {
                let text = |key: &str| item.get(key).and_then(Value::as_str);
                if let (Some(room_id), Some(event_id), Some(ts)) = (
                    text("room_id"),
                    text("event_id"),
                    item.get(ts_field).and_then(timestamp),
                ) {
                    self.add(room_id, event_id, mark, ts);
                }
            }
        }
    }

    fn add_list(&mut self, list: &SavedList) {
        for item in &list.saved {
            self.add(&item.room_id, &item.event_id, Mark::Saved, item.saved_ts_ms);
        }
        for item in &list.removed {
            self.add(
                &item.room_id,
                &item.event_id,
                Mark::Removed,
                item.removed_ts_ms,
            );
        }
    }

    fn build(self, now: u64) -> SavedList {
        let mut list = SavedList::default();
        for ((room_id, event_id), (saved, removed)) in self.0 {
            // `None` sorts before every time, like the old client's -1.
            match (saved, removed) {
                (Some(saved_ts_ms), _) if saved > removed => list.saved.push(SavedMessage {
                    room_id,
                    event_id,
                    saved_ts_ms,
                }),
                (_, Some(removed_ts_ms))
                    if now.saturating_sub(removed_ts_ms) <= REMOVED_KEEP_MS =>
                {
                    list.removed.push(RemovedMessage {
                        room_id,
                        event_id,
                        removed_ts_ms,
                    })
                }
                _ => {}
            }
        }
        // Newest first; ties by (room id, event id), as the old client does
        // with its `room\0event` key.
        list.saved.sort_by(|a, b| {
            b.saved_ts_ms
                .cmp(&a.saved_ts_ms)
                .then_with(|| (&a.room_id, &a.event_id).cmp(&(&b.room_id, &b.event_id)))
        });
        list.removed.sort_by(|a, b| {
            b.removed_ts_ms
                .cmp(&a.removed_ts_ms)
                .then_with(|| (&a.room_id, &a.event_id).cmp(&(&b.room_id, &b.event_id)))
        });
        // Only when two devices together went over the limit: the oldest fall off.
        list.saved.truncate(SAVED_MESSAGES_LIMIT);
        list.removed.truncate(REMOVED_LIMIT);
        list
    }
}

fn is_id(value: &str, sigil: char) -> bool {
    let chars = value.chars().count();
    chars > 1 && chars <= MAX_ID_CHARS && value.starts_with(sigil)
}

/// A non-negative finite JSON number, as milliseconds.
pub(crate) fn timestamp(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let ts = value.as_f64()?;
        // Saturating float-to-int cast; JavaScript clients write integers.
        (ts.is_finite() && ts >= 0.0).then_some(ts as u64)
    })
}

/// Reads stored content (`Null` when there is none).
fn parse(raw: &Value, now: u64) -> SavedList {
    let mut entries = Entries::default();
    entries.add_content(raw);
    entries.build(now)
}

/// The server's list and ours together.
fn merge(remote: &Value, ours: &SavedList, now: u64) -> SavedList {
    let mut entries = Entries::default();
    entries.add_content(remote);
    entries.add_list(ours);
    entries.build(now)
}

/// The content to write: `list` over `base` (the content it was made from),
/// so fields of newer formats or other clients survive.
fn to_content(list: &SavedList, base: &Value) -> Value {
    let mut content = base.as_object().cloned().unwrap_or_else(Map::new);
    let saved: Vec<Value> = list
        .saved
        .iter()
        .map(|item| {
            json!({ "room_id": item.room_id, "event_id": item.event_id, "saved_ts": item.saved_ts_ms })
        })
        .collect();
    let removed: Vec<Value> = list
        .removed
        .iter()
        .map(|item| {
            json!({ "room_id": item.room_id, "event_id": item.event_id, "removed_ts": item.removed_ts_ms })
        })
        .collect();
    content.insert("version".into(), json!(1));
    content.insert("saved".into(), Value::Array(saved));
    content.insert("removed".into(), Value::Array(removed));
    Value::Object(content)
}

/// Why saving did not change the list.
#[derive(Debug, PartialEq, Eq)]
enum SaveError {
    Full,
}

/// Adds a message at the top; `Ok(None)` when it is already saved.
fn save(
    list: &SavedList,
    room_id: &str,
    event_id: &str,
    now: u64,
) -> Result<Option<SavedList>, SaveError> {
    if list.is_saved(room_id, event_id) {
        return Ok(None);
    }
    if list.saved.len() >= SAVED_MESSAGES_LIMIT {
        return Err(SaveError::Full);
    }
    let marker = list
        .removed
        .iter()
        .find(|item| item.room_id == room_id && item.event_id == event_id);
    // Newer than its removal marker even when this device's clock is behind
    // the one that removed it.
    let saved_ts = marker.map_or(now, |marker| now.max(marker.removed_ts_ms + 1));
    let mut entries = Entries::default();
    entries.add_list(list);
    entries.add(room_id, event_id, Mark::Saved, saved_ts);
    Ok(Some(entries.build(now)))
}

/// Removes a message and leaves a marker; `None` when it was not saved.
fn remove(list: &SavedList, room_id: &str, event_id: &str, now: u64) -> Option<SavedList> {
    let current = list
        .saved
        .iter()
        .find(|item| item.room_id == room_id && item.event_id == event_id)?;
    let mut entries = Entries::default();
    entries.add_list(list);
    entries.add(
        room_id,
        event_id,
        Mark::Removed,
        now.max(current.saved_ts_ms + 1),
    );
    Some(entries.build(now))
}

/// Whether the server's list misses something of ours (another device's
/// write crossed ours), so the merge has to be written again.
fn needs_rewrite(remote: &Value, ours: &SavedList, now: u64) -> bool {
    parse(remote, now) != merge(remote, ours, now)
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// One read-change-write at a time, so two quick clicks do not overwrite each
/// other.
static WRITES: Mutex<()> = Mutex::const_new(());

/// The newest list on the server, not only what the last sync brought;
/// `Null` when there is none. A network error stays an error: never
/// overwrite server data after one.
async fn fetch(client: &Client) -> Result<Value> {
    let raw = client
        .account()
        .fetch_account_data(SAVED_MESSAGES_TYPE.into())
        .await?;
    Ok(match raw {
        Some(raw) => raw.deserialize_as_unchecked()?,
        None => Value::Null,
    })
}

async fn write(client: &Client, content: &Value) -> Result<()> {
    let raw: Raw<AnyGlobalAccountDataEventContent> = Raw::new(content)?.cast_unchecked();
    client
        .account()
        .set_account_data_raw(SAVED_MESSAGES_TYPE.into(), raw)
        .await?;
    Ok(())
}

/// Applies `change` to the server's list and writes it. If another device
/// wrote in between, the read afterwards shows it and the merge is written
/// once more.
async fn update(
    client: &Client,
    change: impl FnOnce(&SavedList, u64) -> Result<Option<SavedList>>,
) -> Result<()> {
    let _guard = WRITES.lock().await;
    let remote = fetch(client).await?;
    let base = parse(&remote, now_ms());
    let Some(next) = change(&base, now_ms())? else {
        return Ok(());
    };
    write(client, &to_content(&next, &remote)).await?;
    let after = fetch(client).await?;
    let now = now_ms();
    if needs_rewrite(&after, &next, now) {
        write(client, &to_content(&merge(&after, &next, now), &after)).await?;
    }
    Ok(())
}

fn check_ids(room_id: &str, event_id: &str) -> Result<()> {
    if !is_id(room_id, '!') || !is_id(event_id, '$') {
        bail!("Not a message: {room_id} {event_id}");
    }
    Ok(())
}

impl Core {
    /// The saved messages, newest first (#49).
    pub fn saved_messages(&self) -> CoreFuture<Vec<SavedMessage>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let content = match fetch(&client).await {
                Ok(content) => content,
                // Offline: what the last sync stored is better than nothing.
                Err(err) => match client
                    .account()
                    .account_data_raw(SAVED_MESSAGES_TYPE.into())
                    .await
                {
                    Ok(Some(raw)) => raw.deserialize_as_unchecked()?,
                    _ => return Err(err),
                },
            };
            Ok(parse(&content, now_ms()).saved)
        })
    }

    /// Saves a message at the top of the list. Saving a saved message does
    /// nothing; a full list fails with the text the user sees.
    pub fn save_message(&self, room_id: String, event_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            check_ids(&room_id, &event_id)?;
            let client = core.client().await?;
            update(&client, |list, now| {
                save(list, &room_id, &event_id, now).map_err(|SaveError::Full| {
                    anyhow::anyhow!(
                        "You can save up to {SAVED_MESSAGES_LIMIT} messages. \
                         Remove some from Inbox > Saved first."
                    )
                })
            })
            .await
        })
    }

    /// Removes a message from the list; removing one that is not saved does
    /// nothing.
    pub fn unsave_message(&self, room_id: String, event_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            check_ids(&room_id, &event_id)?;
            let client = core.client().await?;
            update(&client, |list, now| {
                Ok(remove(list, &room_id, &event_id, now))
            })
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000_000;
    const DAY: u64 = 24 * 60 * 60 * 1000;

    fn saved(room: &str, event: &str, ts: u64) -> SavedMessage {
        SavedMessage {
            room_id: room.into(),
            event_id: event.into(),
            saved_ts_ms: ts,
        }
    }

    fn removed(room: &str, event: &str, ts: u64) -> RemovedMessage {
        RemovedMessage {
            room_id: room.into(),
            event_id: event.into(),
            removed_ts_ms: ts,
        }
    }

    #[test]
    fn parses_the_previous_clients_content() {
        let content = json!({
            "version": 1,
            "saved": [
                { "room_id": "!a:x", "event_id": "$1", "saved_ts": NOW - 10 },
                { "room_id": "!b:x", "event_id": "$2", "saved_ts": NOW },
            ],
            "removed": [{ "room_id": "!a:x", "event_id": "$3", "removed_ts": NOW - DAY }],
        });
        assert_eq!(
            parse(&content, NOW),
            SavedList {
                saved: vec![saved("!b:x", "$2", NOW), saved("!a:x", "$1", NOW - 10)],
                removed: vec![removed("!a:x", "$3", NOW - DAY)],
            }
        );
    }

    #[test]
    fn malformed_entries_are_skipped_and_duplicates_keep_the_newest_time() {
        let content = json!({
            "saved": [
                { "room_id": "a", "event_id": "$1", "saved_ts": 1 },
                { "room_id": "!a:x", "event_id": "1", "saved_ts": 1 },
                { "room_id": "!a:x", "event_id": "$1", "saved_ts": -5 },
                { "room_id": "!a:x", "event_id": "$1", "saved_ts": "5" },
                { "room_id": "!a:x", "event_id": "$1" },
                { "room_id": "!", "event_id": "$1", "saved_ts": 1 },
                { "room_id": format!("!{}", "r".repeat(255)), "event_id": "$1", "saved_ts": 1 },
                "nonsense",
                { "room_id": "!a:x", "event_id": "$1", "saved_ts": 7 },
                { "room_id": "!a:x", "event_id": "$1", "saved_ts": 9.0 },
                { "room_id": "!a:x", "event_id": "$1", "saved_ts": 3 },
            ],
            "removed": "nonsense",
        });
        assert_eq!(
            parse(&content, NOW),
            SavedList {
                saved: vec![saved("!a:x", "$1", 9)],
                removed: vec![],
            }
        );
        assert_eq!(parse(&Value::Null, NOW), SavedList::default());
        assert_eq!(parse(&json!([1, 2]), NOW), SavedList::default());
    }

    #[test]
    fn the_newer_of_saved_and_removed_wins_and_old_markers_expire() {
        let content = json!({
            "saved": [
                { "room_id": "!a:x", "event_id": "$1", "saved_ts": 10 },
                { "room_id": "!a:x", "event_id": "$2", "saved_ts": 30 },
                { "room_id": "!a:x", "event_id": "$3", "saved_ts": 5 },
            ],
            "removed": [
                { "room_id": "!a:x", "event_id": "$1", "removed_ts": NOW - DAY },
                { "room_id": "!a:x", "event_id": "$2", "removed_ts": 20 },
                { "room_id": "!a:x", "event_id": "$3", "removed_ts": 6 },
                { "room_id": "!a:x", "event_id": "$4", "removed_ts": NOW - 31 * DAY },
            ],
        });
        let list = parse(&content, NOW);
        assert_eq!(list.saved, vec![saved("!a:x", "$2", 30)]);
        // $3's marker is older than 30 days, $4's too: both dropped.
        assert_eq!(list.removed, vec![removed("!a:x", "$1", NOW - DAY)]);
    }

    #[test]
    fn ties_sort_by_room_then_event_and_limits_cut_the_oldest() {
        let items: Vec<Value> = (0..SAVED_MESSAGES_LIMIT + 2)
            .map(|i| json!({ "room_id": "!r:x", "event_id": format!("${i:03}"), "saved_ts": i }))
            .collect();
        let list = parse(&json!({ "saved": items }), NOW);
        assert_eq!(list.saved.len(), SAVED_MESSAGES_LIMIT);
        assert_eq!(list.saved[0].event_id, "$301");
        assert_eq!(list.saved.last().map(|s| s.saved_ts_ms), Some(2));

        let ties = json!({ "saved": [
            { "room_id": "!b:x", "event_id": "$1", "saved_ts": 1 },
            { "room_id": "!a:x", "event_id": "$2", "saved_ts": 1 },
            { "room_id": "!a:x", "event_id": "$1", "saved_ts": 1 },
        ] });
        let order: Vec<_> = parse(&ties, NOW)
            .saved
            .into_iter()
            .map(|s| (s.room_id, s.event_id))
            .collect();
        assert_eq!(
            order,
            [
                ("!a:x".to_owned(), "$1".to_owned()),
                ("!a:x".to_owned(), "$2".to_owned()),
                ("!b:x".to_owned(), "$1".to_owned()),
            ]
        );
    }

    #[test]
    fn saving_puts_the_message_on_top() {
        let list = SavedList {
            saved: vec![saved("!a:x", "$1", NOW - 5)],
            removed: vec![],
        };
        let next = save(&list, "!b:x", "$2", NOW)
            .expect("not full")
            .expect("changed");
        assert_eq!(
            next.saved,
            vec![saved("!b:x", "$2", NOW), saved("!a:x", "$1", NOW - 5)]
        );
        assert_eq!(save(&next, "!b:x", "$2", NOW + 1), Ok(None));
    }

    #[test]
    fn saving_again_beats_the_removal_marker_even_with_a_slow_clock() {
        let list = SavedList {
            saved: vec![],
            removed: vec![removed("!a:x", "$1", NOW + 1000)],
        };
        let next = save(&list, "!a:x", "$1", NOW)
            .expect("not full")
            .expect("changed");
        assert_eq!(next.saved, vec![saved("!a:x", "$1", NOW + 1001)]);
        assert!(next.removed.is_empty());
    }

    #[test]
    fn a_full_list_refuses_one_more() {
        let list = SavedList {
            saved: (0..SAVED_MESSAGES_LIMIT)
                .map(|i| saved("!a:x", &format!("${i}"), i as u64))
                .collect(),
            removed: vec![],
        };
        assert_eq!(save(&list, "!a:x", "$new", NOW), Err(SaveError::Full));
        // Saving one that is already there is still fine.
        assert_eq!(save(&list, "!a:x", "$0", NOW), Ok(None));
    }

    #[test]
    fn removing_leaves_a_marker_newer_than_the_save() {
        let list = SavedList {
            saved: vec![saved("!a:x", "$1", NOW + 50), saved("!a:x", "$2", 1)],
            removed: vec![],
        };
        let next = remove(&list, "!a:x", "$1", NOW).expect("was saved");
        assert_eq!(next.saved, vec![saved("!a:x", "$2", 1)]);
        assert_eq!(next.removed, vec![removed("!a:x", "$1", NOW + 51)]);
        assert_eq!(remove(&next, "!a:x", "$1", NOW), None);
    }

    #[test]
    fn crossed_writes_merge_and_need_a_rewrite() {
        // Device B saved $2 after we read; our write then replaced B's list.
        let ours = SavedList {
            saved: vec![saved("!a:x", "$1", NOW)],
            removed: vec![],
        };
        let theirs = json!({ "version": 1, "saved": [
            { "room_id": "!a:x", "event_id": "$2", "saved_ts": NOW - 1 },
        ], "removed": [] });
        assert!(needs_rewrite(&theirs, &ours, NOW));
        let merged = merge(&theirs, &ours, NOW);
        assert_eq!(
            merged.saved,
            vec![saved("!a:x", "$1", NOW), saved("!a:x", "$2", NOW - 1)]
        );
        // Once the server has everything of ours, nothing more to write.
        let written = to_content(&merged, &theirs);
        assert!(!needs_rewrite(&written, &ours, NOW));
    }

    #[test]
    fn writing_keeps_unknown_fields() {
        let base = json!({
            "version": 1,
            "saved": [],
            "removed": [],
            "app.diddy.future": { "pinned": true },
        });
        let list = SavedList {
            saved: vec![saved("!a:x", "$1", 5)],
            removed: vec![removed("!a:x", "$2", 6)],
        };
        assert_eq!(
            to_content(&list, &base),
            json!({
                "version": 1,
                "saved": [{ "room_id": "!a:x", "event_id": "$1", "saved_ts": 5 }],
                "removed": [{ "room_id": "!a:x", "event_id": "$2", "removed_ts": 6 }],
                "app.diddy.future": { "pinned": true },
            })
        );
        assert_eq!(
            to_content(&SavedList::default(), &Value::Null),
            json!({ "version": 1, "saved": [], "removed": [] })
        );
    }

    #[test]
    fn written_content_reads_back_the_same() {
        let list = SavedList {
            saved: vec![saved("!b:x", "$2", NOW), saved("!a:x", "$1", NOW - 1)],
            removed: vec![removed("!a:x", "$3", NOW - 2)],
        };
        assert_eq!(parse(&to_content(&list, &Value::Null), NOW), list);
    }

    #[test]
    fn ids_are_checked_before_writing() {
        assert!(check_ids("!a:x", "$1").is_ok());
        assert!(check_ids("a:x", "$1").is_err());
        assert!(check_ids("!a:x", "").is_err());
    }
}
