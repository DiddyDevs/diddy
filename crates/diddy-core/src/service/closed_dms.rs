//! "Close DM" (#501): commands on `Core` and the account data behind them,
//! see [`crate::closed_dms`].
//!
//! A child module of `service`, to keep the closed chats with the core's
//! other state.

use std::sync::{Mutex as StdMutex, PoisonError};

use anyhow::Result;
use matrix_sdk::Client;
use matrix_sdk::ruma::events::{AnyGlobalAccountDataEvent, AnyGlobalAccountDataEventContent};
use matrix_sdk::ruma::serde::Raw;
use serde_json::Value;
use tokio::sync::Mutex;
use tracing::warn;

use super::membership::find_room;
use super::{Core, CoreFuture};
use crate::closed_dms::{
    CLOSED_DMS_TYPE, ClosedDms, close_content, is_hidden, parse_closed_dms, reopen_content,
};

/// The closed chats as last read or written, so the room list does not read
/// the store on every update. `None` until known.
#[derive(Default)]
pub(super) struct ClosedDmCache(StdMutex<Option<ClosedDms>>);

impl ClosedDmCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<ClosedDms>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self) -> Option<ClosedDms> {
        self.lock().clone()
    }

    fn set(&self, closed: ClosedDms) {
        *self.lock() = Some(closed);
    }

    pub(super) fn clear(&self) {
        *self.lock() = None;
    }
}

/// One read-change-write at a time, so closing two chats quickly does not
/// lose one.
static WRITES: Mutex<()> = Mutex::const_new(());

/// The newest content on the server; `Null` when there is none. A network
/// error stays an error: never overwrite server data after one.
async fn fetch(client: &Client) -> Result<Value> {
    let raw = client
        .account()
        .fetch_account_data(CLOSED_DMS_TYPE.into())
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
        .set_account_data_raw(CLOSED_DMS_TYPE.into(), raw)
        .await?;
    Ok(())
}

impl Core {
    /// The closed direct chats: what this session last read or wrote, or else
    /// what the last sync stored.
    pub(super) async fn closed_dms(&self, client: &Client) -> ClosedDms {
        if let Some(closed) = self.inner.closed_dms.get() {
            return closed;
        }
        let stored = match client
            .account()
            .account_data_raw(CLOSED_DMS_TYPE.into())
            .await
        {
            Ok(Some(raw)) => raw.deserialize_as_unchecked::<Value>(),
            Ok(None) => Ok(Value::Null),
            Err(err) => {
                warn!("reading the closed direct chats failed: {err:#}");
                return ClosedDms::new();
            }
        };
        match stored {
            Ok(content) => {
                let closed = parse_closed_dms(&content);
                self.inner.closed_dms.set(closed.clone());
                closed
            }
            Err(err) => {
                warn!("reading the closed direct chats failed: {err:#}");
                ClosedDms::new()
            }
        }
    }

    /// Follows changes from the user's other devices: the room list hides or
    /// shows their chats too.
    pub(super) fn watch_closed_dms(&self, client: &Client) {
        // Weak: the client stores its handlers (see `WeakCore`).
        let core = self.downgrade();
        client.add_event_handler(
            move |event: Raw<AnyGlobalAccountDataEvent>, client: Client| {
                let core = core.clone();
                async move {
                    if event.get_field::<String>("type").ok().flatten().as_deref()
                        != Some(CLOSED_DMS_TYPE)
                    {
                        return;
                    }
                    let Some(core) = core.upgrade() else {
                        return;
                    };
                    let content = event
                        .get_field::<Value>("content")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    core.inner.closed_dms.set(parse_closed_dms(&content));
                    core.emit_room_state(&client).await;
                }
            },
        );
    }

    /// Takes a direct chat off the room list on all of the user's devices,
    /// without leaving it: the other person notices nothing. It shows up
    /// again with the next message, or when the user opens it.
    pub fn close_dm(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = find_room(&client, &room_id)?;
            let recency = room.recency_stamp().map(u64::from);
            let _guard = WRITES.lock().await;
            let current = fetch(&client).await?;
            // Chats that have had a message since they were closed are on
            // the list again: their marks can go.
            let content = close_content(
                &current,
                &room_id,
                recency,
                crate::saved_messages::now_ms(),
                |id, mark| {
                    id != room_id
                        && find_room(&client, id).is_ok_and(|room| {
                            !is_hidden(Some(mark), room.recency_stamp().map(u64::from))
                        })
                },
            );
            write(&client, &content).await?;
            core.inner.closed_dms.set(parse_closed_dms(&content));
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// Puts a closed direct chat back on the room list; one that is not
    /// closed stays as it is.
    pub fn reopen_dm(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let _guard = WRITES.lock().await;
            let current = fetch(&client).await?;
            let Some(content) = reopen_content(&current, &room_id) else {
                return Ok(());
            };
            write(&client, &content).await?;
            core.inner.closed_dms.set(parse_closed_dms(&content));
            core.emit_room_state(&client).await;
            Ok(())
        })
    }
}
