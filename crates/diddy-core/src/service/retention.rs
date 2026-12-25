//! Reads and writes a room's `m.room.retention` (see [`crate::retention`]).
//!
//! The SDK can do neither: it knows the type as `org.matrix.msc1763.retention`
//! with `m.room.retention` as an alias, so every request it builds, and the
//! state sliding sync asks for, name the unstable type, which Synapse ignores.
//! So the requests are made here, with the SDK's HTTP client and token.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::tasks::time::Instant;
use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt as _;
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::sync::RoomUpdate;
use matrix_sdk::{Client, Room};
use reqwest::{Method, StatusCode, Url};
use serde_json::Value;
use tokio::sync::{broadcast::error::RecvError, watch};
use tracing::warn;

use super::Core;
use crate::retention::{self, RETENTION_EVENT, Retention};
use crate::room_settings::has_state_type;

/// How long what the server said is used before it is asked again. Sync does
/// not bring every change: it is not asked for this event.
const MAX_AGE: Duration = Duration::from_secs(10 * 60);
/// How long to wait after the server could not be asked.
const RETRY_AFTER: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound on cached room retention entries to prevent unbounded growth.
const RETENTION_CACHE_LIMIT: usize = 128;

/// What the server said last, per room.
#[derive(Clone, Default)]
pub(crate) struct RetentionCache(Arc<StdMutex<HashMap<OwnedRoomId, (Instant, Value)>>>);

impl RetentionCache {
    fn lock(&self) -> MutexGuard<'_, HashMap<OwnedRoomId, (Instant, Value)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The content, if it is younger than `max_age`.
    fn fresh(&self, room_id: &RoomId, max_age: Duration) -> Option<Value> {
        let cache = self.lock();
        let (at, content) = cache.get(room_id)?;
        (at.elapsed() < max_age).then(|| content.clone())
    }

    fn insert(&self, room_id: OwnedRoomId, content: Value) {
        let mut cache = self.lock();
        if !cache.contains_key(&room_id) && cache.len() >= RETENTION_CACHE_LIMIT {
            cache.retain(|_, (at, _)| at.elapsed() < MAX_AGE);
            if cache.len() >= RETENTION_CACHE_LIMIT
                && let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(id, _)| id.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(room_id, (Instant::now(), content));
    }

    pub(crate) fn clear(&self) {
        self.lock().clear();
    }
}

/// Where the room's event is read and written.
fn state_url(mut homeserver: Url, room_id: &RoomId) -> Result<Url> {
    homeserver
        .path_segments_mut()
        .map_err(|()| anyhow!("the homeserver address cannot have a path"))?
        .pop_if_empty()
        .extend([
            "_matrix",
            "client",
            "v3",
            "rooms",
            room_id.as_str(),
            "state",
            RETENTION_EVENT,
            "",
        ]);
    Ok(homeserver)
}

/// One request with the access token, which is refreshed once if it expired,
/// as the SDK does for its own requests.
async fn send(
    client: &Client,
    method: Method,
    room_id: &RoomId,
    body: Option<&Value>,
) -> Result<(StatusCode, Value)> {
    let url = state_url(client.homeserver(), room_id)?;
    let send = || {
        let mut request = client
            .http_client()
            .raw()
            .request(method.clone(), url.clone())
            .timeout(REQUEST_TIMEOUT);
        if let Some(token) = client.access_token() {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        request.send()
    };
    let mut response = send().await?;
    if response.status() == StatusCode::UNAUTHORIZED && client.refresh_access_token().await.is_ok()
    {
        response = send().await?;
    }
    let status = response.status();
    let body = response.json().await.unwrap_or(Value::Null);
    Ok((status, body))
}

/// The content an answer to reading the event stands for; `Null` if the room
/// has none.
fn read_answer(status: StatusCode, body: Value) -> Result<Value> {
    if status.is_success() && body.is_object() {
        return Ok(body);
    }
    if status == StatusCode::NOT_FOUND && body["errcode"] == "M_NOT_FOUND" {
        return Ok(Value::Null);
    }
    bail!(diddy_i18n::t!(
        "The server answered {{status}}.",
        status = status
    ))
}

/// Where the last answer is kept across restarts.
fn cache_key(room_id: &RoomId) -> String {
    format!("diddy.retention.{room_id}")
}

async fn stored(room: &Room) -> Option<Value> {
    let bytes = room
        .client()
        .state_store()
        .get_custom_value(cache_key(room.room_id()).as_bytes())
        .await
        .ok()??;
    serde_json::from_slice(&bytes).ok()
}

async fn remember(cache: &RetentionCache, room: &Room, content: &Value) {
    cache.insert(room.room_id().to_owned(), content.clone());
    if let Ok(bytes) = serde_json::to_vec(content)
        && let Err(err) = room
            .client()
            .state_store()
            .set_custom_value_no_read(cache_key(room.room_id()).as_bytes(), bytes)
            .await
    {
        warn!("keeping the room's message retention failed: {err:#}");
    }
}

/// The cutoff from what the server said last, without asking it: for sync
/// handlers, which must not wait.
pub(crate) async fn known_cutoff(room: &Room) -> Option<u64> {
    let content = stored(room).await?;
    retention::cutoff(retention::now_ms(), hide_after(&content))
}

/// The age at which the room's messages are hidden from what the server said
/// last, without asking it: for the room list.
pub(crate) async fn known_hide_after(room: &Room) -> Option<u64> {
    hide_after(&stored(room).await?)
}

/// Asks the server.
async fn fetch(cache: &RetentionCache, room: &Room) -> Result<Value> {
    let (status, body) = send(&room.client(), Method::GET, room.room_id(), None).await?;
    let content = read_answer(status, body)?;
    remember(cache, room, &content).await;
    Ok(content)
}

fn hide_after(content: &Value) -> Option<u64> {
    Retention::from_content(content).hide_after()
}

/// Whether what arrived about a room may have changed its retention event: it
/// is in there, or something was left out.
pub(crate) fn may_change_retention(update: &Result<RoomUpdate, RecvError>) -> bool {
    match update {
        Ok(RoomUpdate::Joined { updates, .. }) => {
            updates.timeline.limited
                || has_state_type(&updates.state, &updates.timeline.events, |kind| {
                    kind == RETENTION_EVENT
                })
        }
        Ok(_) => false,
        Err(err) => matches!(err, RecvError::Lagged(_)),
    }
}

impl Core {
    /// The content of the room's retention event as the server has it, at most
    /// `max_age` old, or as it last said if it cannot be asked. `None` if it
    /// never did.
    pub(crate) async fn retention_content(&self, room: &Room, max_age: Duration) -> Option<Value> {
        let cache = self.retention_cache();
        if let Some(content) = cache.fresh(room.room_id(), max_age) {
            return Some(content);
        }
        match fetch(cache, room).await {
            Ok(content) => Some(content),
            Err(err) => {
                warn!("reading the room's message retention failed: {err:#}");
                match cache.fresh(room.room_id(), Duration::MAX) {
                    Some(content) => Some(content),
                    None => stored(room).await,
                }
            }
        }
    }

    /// Messages of the room sent before this are not shown, for the lists that
    /// are loaded on demand. See [`retention::is_expired`].
    pub(crate) async fn retention_cutoff(&self, room: &Room) -> Option<u64> {
        let content = self.retention_content(room, MAX_AGE).await?;
        retention::cutoff(retention::now_ms(), hide_after(&content))
    }

    /// [`Core::retention_cutoff`] of each of these rooms, by room id. Rooms
    /// that keep everything are left out.
    pub(crate) async fn retention_cutoffs(&self, rooms: Vec<Room>) -> HashMap<String, u64> {
        futures_util::stream::iter(rooms)
            .map(|room| async move {
                let cutoff = self.retention_cutoff(&room).await?;
                Some((room.room_id().to_string(), cutoff))
            })
            .buffer_unordered(8)
            .filter_map(std::future::ready)
            .collect()
            .await
    }

    /// Sends a new limit, or none, keeping what else the event holds.
    pub(crate) async fn set_retention(&self, room: &Room, max: Option<u64>) -> Result<()> {
        let failed = diddy_i18n::t!("The change was not saved.");
        // From the server, so a change that has not arrived is not overwritten.
        let current = fetch(self.retention_cache(), room).await.context(failed)?;
        let next = retention::content_with_max_lifetime(&current, max);
        // A room without the event stays without one.
        if next == current || (current.is_null() && max.is_none()) {
            return Ok(());
        }
        let (status, answer) = send(&room.client(), Method::PUT, room.room_id(), Some(&next))
            .await
            .context(failed)?;
        if !status.is_success() {
            let why = answer["error"].as_str().unwrap_or(status.as_str());
            bail!("{failed} {why}");
        }
        remember(self.retention_cache(), room, &next).await;
        Ok(())
    }

    /// The age at which the room's messages are hidden, as far as it is known.
    /// Of a room nothing is known about the server is asked, for the next time.
    pub(crate) async fn expected_retention(&self, room: &Room) -> Option<u64> {
        if let Some(content) = stored(room).await {
            return hide_after(&content);
        }
        let (core, room) = (self.clone(), room.clone());
        self.spawn(async move { core.retention_content(&room, MAX_AGE).await });
        None
    }

    /// The age at which the room's messages are hidden, kept up to date while
    /// the receiver lives. What is known already is there at once. A room seen
    /// for the first time does not wait for the server: its messages would
    /// wait with it, for a limit that hardly any room has.
    pub(crate) async fn watch_retention(&self, room: Room) -> watch::Receiver<Option<u64>> {
        // Subscribed before the first read, so no change falls in between.
        let mut updates = room.client().subscribe_to_room_updates(room.room_id());
        let cache = self.retention_cache().clone();
        let mut known = cache.fresh(room.room_id(), MAX_AGE);
        let ask = known.is_none();
        if known.is_none() {
            known = stored(&room).await;
        }
        let (tx, rx) = watch::channel(known.as_ref().and_then(hide_after));
        self.spawn(async move {
            let refresh = async {
                let mut wait = if ask { Duration::ZERO } else { MAX_AGE };
                loop {
                    let next = Instant::now() + wait;
                    // Until the event may have changed, or it is time to ask.
                    loop {
                        tokio::select! {
                            _ = crate::tasks::time::sleep_until(next) => break,
                            update = updates.recv() => {
                                if matches!(update, Err(RecvError::Closed)) {
                                    return;
                                }
                                if may_change_retention(&update) {
                                    break;
                                }
                            }
                        }
                    }
                    wait = match fetch(&cache, &room).await {
                        Ok(content) => {
                            let next = hide_after(&content);
                            tx.send_if_modified(|age| std::mem::replace(age, next) != next);
                            MAX_AGE
                        }
                        Err(err) => {
                            warn!("reading the room's message retention failed: {err:#}");
                            RETRY_AFTER
                        }
                    };
                }
            };
            tokio::select! {
                _ = tx.closed() => {}
                _ = refresh => {}
            }
        });
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::events::StateEventType;
    use matrix_sdk::ruma::room_id;
    use serde_json::json;

    #[test]
    fn the_sdk_names_the_type_synapse_ignores() {
        // Why the requests are made here. If this fails, the SDK can.
        assert_eq!(
            StateEventType::from(RETENTION_EVENT).to_string(),
            "org.matrix.msc1763.retention"
        );
    }

    #[test]
    fn the_request_names_the_stable_type() {
        let room = room_id!("!a/b:example.org");
        for homeserver in ["https://example.org", "https://example.org/"] {
            let url = state_url(Url::parse(homeserver).unwrap(), room).unwrap();
            assert_eq!(
                url.as_str(),
                "https://example.org/_matrix/client/v3/rooms/!a%2Fb:example.org\
                 /state/m.room.retention/"
            );
        }
        let below = state_url(Url::parse("https://example.org/matrix/").unwrap(), room).unwrap();
        assert!(below.path().starts_with("/matrix/_matrix/client/v3/"));
    }

    #[test]
    fn only_a_clear_answer_counts() {
        let policy = json!({"max_lifetime": 1});
        assert_eq!(read_answer(StatusCode::OK, policy.clone()).unwrap(), policy);
        let missing = json!({"errcode": "M_NOT_FOUND"});
        assert_eq!(
            read_answer(StatusCode::NOT_FOUND, missing).unwrap(),
            Value::Null
        );
        for (status, body) in [
            (StatusCode::NOT_FOUND, json!({"errcode": "M_UNRECOGNIZED"})),
            (StatusCode::FORBIDDEN, json!({"errcode": "M_FORBIDDEN"})),
            (StatusCode::OK, Value::Null),
            (StatusCode::BAD_GATEWAY, Value::Null),
        ] {
            assert!(read_answer(status, body).is_err(), "{status}");
        }
    }

    #[test]
    fn retention_cache_is_bounded_and_clears() {
        let cache = RetentionCache::default();
        for i in 0..(RETENTION_CACHE_LIMIT + 32) {
            let id = matrix_sdk::ruma::OwnedRoomId::try_from(format!("!r{i}:example.org")).unwrap();
            cache.insert(id, json!({"max_lifetime": i}));
        }
        assert!(cache.lock().len() <= RETENTION_CACHE_LIMIT);
        cache.clear();
        assert!(cache.lock().is_empty());
    }
}
