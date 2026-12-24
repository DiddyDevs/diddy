//! "Close DM" (#501): commands on `Core` and the account data behind them,
//! see [`crate::closed_dms`].
//!
//! A child module of `service`, to keep the closed chats with the core's
//! other state.

use std::sync::{Mutex as StdMutex, PoisonError};

use anyhow::Result;
use matrix_sdk::Client;
use matrix_sdk::ruma::events::AnyGlobalAccountDataEvent;
use matrix_sdk::ruma::serde::Raw;
use serde_json::Value;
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
            let now = crate::saved_messages::now_ms();
            let rooms = client.clone();
            // Chats that have had a message since they were closed are on
            // the list again: their marks can go.
            let close = move |current: &Value| {
                let content = close_content(current, &room_id, recency, now, |id, mark| {
                    id != room_id
                        && find_room(&rooms, id).is_ok_and(|room| {
                            !is_hidden(Some(mark), room.recency_stamp().map(u64::from))
                        })
                });
                Ok((content != *current).then_some(content))
            };
            core.change_closed_dms(&client, close).await
        })
    }

    /// Puts a closed direct chat back on the room list; one that is not
    /// closed stays as it is.
    pub fn reopen_dm(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let reopen = move |current: &Value| Ok(reopen_content(current, &room_id));
            core.change_closed_dms(&client, reopen).await
        })
    }

    async fn change_closed_dms(
        &self,
        client: &Client,
        change: impl Fn(&Value) -> Result<Option<Value>>
        + crate::tasks::SendOutsideWasm
        + crate::tasks::SyncOutsideWasm
        + 'static,
    ) -> Result<()> {
        let written = self
            .change_account_list(client, CLOSED_DMS_TYPE, change)
            .await?;
        if let Some(content) = written {
            self.inner.closed_dms.set(parse_closed_dms(&content));
            self.emit_room_state(client).await;
        }
        Ok(())
    }
}
