//! Changes to lists in the account data that are not lost when another device
//! writes at the same moment (#804).
//!
//! Matrix account data has no "write only if unchanged": two devices that read
//! the same list, change it and write it take each other's change back, and
//! nobody notices. So every write leaves an ID in the content, in
//! [`WRITES_FIELD`] next to those of the writes it was made from. A content
//! that comes from before one of our writes but does not have its ID was made
//! without knowing of it: the change is made again. If it has the ID, the other
//! device knew our change, and whatever it did about it was meant.
//!
//! Other clients may drop the field. Then nobody can tell, and their content
//! stands.
//!
//! The rules are in [`Journal`], without a client or a clock.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use matrix_sdk::Client;
use matrix_sdk::ruma::OwnedUserId;
use matrix_sdk::ruma::events::{AnyGlobalAccountDataEvent, AnyGlobalAccountDataEventContent};
use matrix_sdk::ruma::serde::Raw;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::saved_messages::now_ms;
use crate::service::Core;

/// The IDs of the last writes, the newest last.
const WRITES_FIELD: &str = "app.diddy.writes";
/// So many IDs are kept.
const WRITES_KEPT: usize = 20;
/// How long we look after a change. Another device reads and writes within
/// moments of each other, so nothing older than this gets lost.
const KEEP_MS: u64 = 5 * 60 * 1000;
/// How long to wait before each try to bring a lost change back.
const RETRIES: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_secs(5),
    Duration::from_secs(20),
    Duration::from_secs(60),
];

/// A change to a content: the content afterwards, or `None` when it has the
/// change already. It may be made more than once, on different contents.
#[cfg(target_family = "wasm")]
pub(crate) type Change = Arc<dyn Fn(&Value) -> Result<Option<Value>>>;
#[cfg(not(target_family = "wasm"))]
pub(crate) type Change = Arc<dyn Fn(&Value) -> Result<Option<Value>> + Send + Sync>;

/// The changes this device made to one list a moment ago.
#[derive(Clone, Debug, Default)]
struct Journal(Vec<Written>);

/// A write of ours.
#[derive(Clone)]
struct Written {
    id: String,
    /// The IDs in the content it was made from.
    base: Vec<String>,
    changes: Vec<Change>,
    at_ms: u64,
}

impl fmt::Debug for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} on {:?} at {}", self.id, self.base, self.at_ms)
    }
}

/// What has to be written, for [`Journal::wrote`] afterwards.
struct Write {
    content: Value,
    written: Written,
    /// Writes of ours that got lost and are part of this one.
    again: Vec<String>,
}

/// The IDs in `content`. One without any gets an ID made of the content
/// itself, the same on every device.
fn writes(content: &Value) -> Vec<String> {
    let ids = content.get(WRITES_FIELD).and_then(Value::as_array);
    let ids: Vec<String> = ids
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    if ids.is_empty() {
        let digest = Sha256::digest(content.to_string().as_bytes());
        return vec![format!("#{}", hex::encode(&digest[..8]))];
    }
    ids
}

impl Journal {
    /// The writes of ours that whoever wrote `content` did not know of.
    fn lost(&self, content: &Value) -> Vec<&Written> {
        let ids = writes(content);
        let lost = |written: &&Written| {
            let from_before = written.base.iter().any(|id| ids.contains(id));
            from_before && !ids.contains(&written.id)
        };
        self.0.iter().filter(lost).collect()
    }

    /// What to write so that `content` has the lost changes and `change`;
    /// `None` when it has them. `id` is a new ID.
    fn next(
        &self,
        content: &Value,
        change: Option<Change>,
        id: String,
        now: u64,
    ) -> Result<Option<Write>> {
        let lost = self.lost(content);
        let again = lost.iter().map(|written| written.id.clone()).collect();
        let mut next = content.clone();
        let mut changes = Vec::new();
        for old in lost.iter().flat_map(|written| &written.changes) {
            // One that does not fit any more, e.g. as the list is full, is over.
            if let Ok(Some(changed)) = old(&next) {
                next = changed;
                changes.push(old.clone());
            }
        }
        if let Some(change) = change
            && let Some(changed) = change(&next)?
        {
            next = changed;
            changes.push(change);
        }
        if changes.is_empty() {
            return Ok(None);
        }
        let base = writes(content);
        let mut ids = base.clone();
        ids.push(id.clone());
        ids.drain(..ids.len().saturating_sub(WRITES_KEPT));
        let mut fields = match next {
            Value::Object(fields) => fields,
            _ => Map::new(),
        };
        fields.insert(WRITES_FIELD.into(), json!(ids));
        Ok(Some(Write {
            content: Value::Object(fields),
            written: Written {
                id,
                base,
                changes,
                at_ms: now,
            },
            again,
        }))
    }

    /// The server has `write`.
    fn wrote(&mut self, write: Write) {
        self.0.retain(|written| !write.again.contains(&written.id));
        self.0.push(write.written);
    }

    /// Forgets writes that are too old to get lost.
    fn forget_old(&mut self, now: u64) {
        self.0
            .retain(|written| now.saturating_sub(written.at_ms) <= KEEP_MS);
    }
}

/// The journals of the lists by account and event type. Locked from reading a
/// content to writing it, so two changes made here do not cross.
#[derive(Default)]
pub(crate) struct AccountLists(Mutex<HashMap<(OwnedUserId, String), Journal>>);

impl AccountLists {
    /// Drops every recorded write and its closure (e.g. on logout or account
    /// switch), so nothing keeps a previous session's `Client` alive.
    pub(crate) async fn clear(&self) {
        self.0.lock().await.clear();
    }
}

/// The newest content on the server; `Null` when there is none. A network
/// error stays an error: never overwrite server data after one.
pub(crate) async fn fetch(client: &Client, event_type: &str) -> Result<Value> {
    let raw = client
        .account()
        .fetch_account_data(event_type.into())
        .await
        .map_err(crate::tasks::error)?;
    Ok(match raw {
        Some(raw) => raw.deserialize_as_unchecked()?,
        None => Value::Null,
    })
}

impl Core {
    /// Makes `change` to the account data `event_type` and sees to it that no
    /// other device takes it back by accident. Returns the content if it was
    /// written, or `None` if it had the change already.
    pub(crate) async fn change_account_list(
        &self,
        client: &Client,
        event_type: &str,
        change: impl Fn(&Value) -> Result<Option<Value>>
        + crate::tasks::SendOutsideWasm
        + crate::tasks::SyncOutsideWasm
        + 'static,
    ) -> Result<Option<Value>> {
        self.write_account_list(client, event_type, Some(Arc::new(change)))
            .await
    }

    async fn write_account_list(
        &self,
        client: &Client,
        event_type: &str,
        change: Option<Change>,
    ) -> Result<Option<Value>> {
        let Some(user) = client.user_id() else {
            return Ok(None);
        };
        let mut journals = self.account_lists().0.lock().await;
        let key = (user.to_owned(), event_type.to_owned());
        let now = now_ms();
        if change.is_none() {
            let Some(journal) = journals.get_mut(&key) else {
                return Ok(None);
            };
            journal.forget_old(now);
            if journal.0.is_empty() {
                journals.remove(&key);
                return Ok(None);
            }
        }
        let journal = journals.entry(key.clone()).or_default();
        journal.forget_old(now);
        if change.is_none() && journal.0.is_empty() {
            journals.remove(&key);
            return Ok(None);
        }
        let content = fetch(client, event_type)
            .await
            .context(diddy_i18n::t!("Could not load the list from the server."))?;
        let id = hex::encode(rand::random::<[u8; 8]>());
        let Some(write) = journal.next(&content, change, id, now)? else {
            return Ok(None);
        };
        if !write.again.is_empty() {
            info!(
                event_type,
                "another device took a change back, making it again"
            );
        }
        let raw: Raw<AnyGlobalAccountDataEventContent> = Raw::new(&write.content)?.cast_unchecked();
        client
            .account()
            .set_account_data_raw(event_type.into(), raw)
            .await
            .map_err(crate::tasks::error)
            .context(diddy_i18n::t!("Could not save the change on the server."))?;
        let content = write.content.clone();
        journal.wrote(write);
        Ok(Some(content))
    }

    /// Looks for lost changes whenever sync brings a list we changed.
    pub(crate) fn watch_account_lists(&self, client: &Client) {
        // Weak: the client stores its handlers (see `WeakCore`).
        let core = self.downgrade();
        client.add_event_handler(
            move |event: Raw<AnyGlobalAccountDataEvent>, client: Client| {
                let core = core.clone();
                async move {
                    let (Some(core), Ok(Some(event_type))) =
                        (core.upgrade(), event.get_field::<String>("type"))
                    else {
                        return;
                    };
                    let looker = core.clone();
                    // Not in the handler: sync would wait for the server.
                    core.spawn(async move {
                        looker.find_lost_changes(&client, &event_type).await;
                    });
                }
            },
        );
    }

    async fn find_lost_changes(&self, client: &Client, event_type: &str) {
        for delay in RETRIES {
            crate::tasks::time::sleep(delay).await;
            // The event may be older than our write: this asks the server.
            match self.write_account_list(client, event_type, None).await {
                Ok(_) => return,
                Err(err) => warn!(event_type, "looking for lost changes failed: {err:#}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(name: &'static str) -> Change {
        Arc::new(move |content| {
            if content["names"].get(name).is_some() {
                return Ok(None);
            }
            let mut next = content.as_object().cloned().unwrap_or_default();
            let mut names = content["names"].as_object().cloned().unwrap_or_default();
            names.insert(name.into(), json!({}));
            next.insert("names".into(), names.into());
            Ok(Some(next.into()))
        })
    }

    fn names(content: &Value) -> Vec<&str> {
        let names = content["names"].as_object();
        let mut names: Vec<_> = names
            .into_iter()
            .flatten()
            .map(|(n, _)| n.as_str())
            .collect();
        names.sort_unstable();
        names
    }

    fn write(journal: &mut Journal, content: &Value, name: &'static str, id: &str) -> Value {
        let write = journal.next(content, Some(add(name)), id.into(), 0);
        let write = write.unwrap().unwrap();
        let content = write.content.clone();
        journal.wrote(write);
        content
    }

    #[test]
    fn a_write_adds_its_id_and_keeps_other_fields() {
        let content = write(
            &mut Journal::default(),
            &json!({ "future": 1, WRITES_FIELD: ["a"] }),
            "x",
            "b",
        );
        assert_eq!(
            content,
            json!({ "future": 1, "names": { "x": {} }, WRITES_FIELD: ["a", "b"] })
        );
        // Nothing to do, nothing to write.
        let again = Journal::default().next(&content, Some(add("x")), "c".into(), 0);
        assert!(again.unwrap().is_none());
    }

    #[test]
    fn a_change_that_a_stale_write_took_back_is_made_again() {
        let (mut ours, mut theirs) = (Journal::default(), Journal::default());
        for start in [Value::Null, json!({ "names": {}, WRITES_FIELD: ["old"] })] {
            write(&mut ours, &start, "x", "x1");
            let stale = write(&mut theirs, &start, "y", "y1");
            let restored = ours.next(&stale, None, "x2".into(), 0).unwrap().unwrap();
            assert_eq!(names(&restored.content), ["x", "y"]);
            assert_eq!(restored.again, ["x1"]);
            let content = restored.content.clone();
            ours.wrote(restored);
            // Both are there now, for both devices.
            for journal in [&mut ours, &mut theirs] {
                assert!(
                    journal
                        .next(&content, None, "z".into(), 0)
                        .unwrap()
                        .is_none()
                );
                journal.0.clear();
            }
        }
    }

    #[test]
    fn a_change_that_was_taken_back_on_purpose_stays_so() {
        let mut ours = Journal::default();
        let content = write(&mut ours, &json!({ WRITES_FIELD: ["old"] }), "x", "x1");
        let mut theirs = content;
        theirs["names"] = json!({});
        theirs[WRITES_FIELD] = json!(["old", "x1", "y1"]);
        assert!(ours.next(&theirs, None, "z".into(), 0).unwrap().is_none());
        // So long ago that our ID has dropped out.
        theirs[WRITES_FIELD] = json!(["y8", "y9"]);
        assert!(ours.next(&theirs, None, "z".into(), 0).unwrap().is_none());
        // Written by a client that does not know the field.
        theirs.as_object_mut().unwrap().remove(WRITES_FIELD);
        assert!(ours.next(&theirs, None, "z".into(), 0).unwrap().is_none());
    }

    #[test]
    fn the_ids_and_the_journal_do_not_grow_forever() {
        let mut journal = Journal::default();
        let mut content = Value::Null;
        for n in 0..50 {
            let name: &'static str = ["a", "b"][n % 2];
            content["names"] = json!({});
            content = write(&mut journal, &content, name, &format!("w{n}"));
        }
        let ids = writes(&content);
        assert_eq!(
            (ids.len(), ids.last().unwrap().as_str()),
            (WRITES_KEPT, "w49")
        );
        journal.forget_old(KEEP_MS);
        assert_eq!(journal.0.len(), 50);
        journal.forget_old(KEEP_MS + 1);
        assert!(journal.0.is_empty());
    }

    #[tokio::test]
    async fn clearing_account_lists_drops_captured_session_handles() {
        let lists = AccountLists::default();
        let handle = Arc::new(());
        let weak = Arc::downgrade(&handle);
        let mut journal = Journal::default();
        let captured = handle.clone();
        let change: Change = Arc::new(move |value| {
            let _keep = &captured;
            let mut next = value.clone();
            next["seen"] = json!(true);
            Ok(Some(next))
        });
        let written = journal
            .next(&Value::Null, Some(change), "w1".into(), 0)
            .unwrap()
            .expect("write");
        journal.wrote(written);
        let user: OwnedUserId = "@alice:example.org".try_into().unwrap();
        lists
            .0
            .lock()
            .await
            .insert((user, "m.direct".into()), journal);
        drop(handle);
        assert!(weak.upgrade().is_some(), "journal holds the closure");

        lists.clear().await;
        assert!(
            weak.upgrade().is_none(),
            "clear must drop captured handles so logout does not leak Client"
        );
    }
}

#[cfg(test)]
mod spec;
