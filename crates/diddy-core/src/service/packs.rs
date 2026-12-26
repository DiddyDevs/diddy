//! The image packs of rooms (MSC2545), which sync does not bring by itself:
//! asks the server for them, remembers them in the account's store for the next
//! start and tells the app when they change.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use futures_util::stream::{self, StreamExt as _};
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::api::client::state::get_state_events;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::{EventId, OwnedRoomId, RoomId};
use matrix_sdk::sync::RoomUpdates;
use matrix_sdk::{Client, Room, RoomState};
use serde_json::Value;
use tokio::sync::{Mutex, watch};
use tracing::warn;

use super::asked_state::StateCache;
use super::{Core, CoreEvent};
use crate::asked_state::{Content, Key, Known, News, Record};
use crate::stickers::ROOM_EMOTES;
use crate::tasks::time::Instant;

/// How many rooms are read from the store at once.
const READ_CONCURRENCY: usize = 8;

/// The packs of a room by their state key.
pub(crate) type Contents = BTreeMap<String, Value>;

/// The content of a pack, which others may have written.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pack(Value);

impl Content for Pack {
    const TYPES: &'static [&'static str] = &[ROOM_EMOTES];

    fn read(_: &Key, _: &str, content: Value) -> Option<Self> {
        is_pack(&content).then_some(Self(content))
    }
}

/// A pack may be empty, but a removed one has nothing at all.
pub(crate) fn is_pack(content: &Value) -> bool {
    content["pack"].is_object() || content["images"].is_object()
}

fn contents(known: &Known<Pack>) -> Contents {
    let packs = known.iter();
    packs
        .map(|((_, key), pack)| (key.clone(), pack.0.clone()))
        .collect()
}

fn known(contents: Contents) -> Known<Pack> {
    let packs = contents.into_iter().filter(|(_, content)| is_pack(content));
    packs
        .map(|(key, content)| ((ROOM_EMOTES.to_owned(), key), Pack(content)))
        .collect()
}

#[derive(Default)]
pub(super) struct PackCache {
    rooms: StateCache<Pack>,
    /// One write to the store at a time, so that the last one has the newest.
    writes: Mutex<()>,
}

impl PackCache {
    pub(super) fn missed_updates(&self) {
        self.rooms.missed_updates();
    }

    pub(super) fn drop_unwatched(&self) {
        self.rooms.drop_unwatched();
    }

    pub(super) fn clear(&self) {
        self.rooms.clear();
    }

    async fn follow(&self, room: &Room) -> watch::Receiver<Record<Pack>> {
        if let Some(record) = self.rooms.get(room.room_id()) {
            return record;
        }
        let remembered = remembered(room).await;
        self.rooms.follow(room.room_id(), known(remembered))
    }

    /// Writes down what is known of `rooms`.
    async fn remember(&self, client: &Client, rooms: &[OwnedRoomId]) {
        let _guard = self.writes.lock().await;
        for room_id in rooms {
            // The account was changed, or nobody needs them any more.
            let Some(record) = self.rooms.get(room_id) else {
                continue;
            };
            let packs = contents(record.borrow().known());
            let written = match serde_json::to_vec(&packs) {
                Ok(bytes) => {
                    let key = cache_key(room_id);
                    let store = client.state_store();
                    store.set_custom_value_no_read(key.as_bytes(), bytes).await
                }
                Err(err) => Err(err.into()),
            };
            if let Err(err) = written {
                warn!("remembering the packs of a room failed: {err:#}");
            }
        }
    }

    /// Of a room the user has left nothing is kept.
    async fn forget(&self, client: &Client, rooms: &[OwnedRoomId]) {
        let _guard = self.writes.lock().await;
        for room_id in rooms {
            let key = cache_key(room_id);
            if let Err(err) = client
                .state_store()
                .remove_custom_value(key.as_bytes())
                .await
            {
                warn!("forgetting the packs of a room failed: {err:#}");
            }
        }
    }
}

fn cache_key(room_id: &RoomId) -> String {
    format!("diddy.room-packs.{room_id}")
}

/// The packs the server had when it was last asked. Before that, those that
/// came by in the timeline, which are all the SDK has.
async fn remembered(room: &Room) -> Contents {
    let key = cache_key(room.room_id());
    let stored = room
        .client()
        .state_store()
        .get_custom_value(key.as_bytes())
        .await;
    if let Ok(Some(bytes)) = stored
        && let Ok(packs) = serde_json::from_slice(&bytes)
    {
        return packs;
    }
    let events = room
        .get_state_events(StateEventType::from(ROOM_EMOTES))
        .await;
    let events = events.unwrap_or_default().into_iter();
    events
        .filter_map(|event| {
            let event: Value = match event {
                RawAnySyncOrStrippedState::Sync(raw) => raw.deserialize_as_unchecked().ok()?,
                RawAnySyncOrStrippedState::Stripped(raw) => raw.deserialize_as_unchecked().ok()?,
            };
            Some((
                event["state_key"].as_str()?.to_owned(),
                event["content"].clone(),
            ))
        })
        .collect()
}

impl Core {
    /// The packs of `rooms`, as far as they are known. Those that may be out of
    /// date are asked about; a [`CoreEvent::StickerPacksChanged`] says so if
    /// the answer is a different one.
    pub(crate) async fn known_packs(
        &self,
        client: &Client,
        rooms: impl IntoIterator<Item = Room>,
    ) -> HashMap<OwnedRoomId, Contents> {
        let cache = &self.inner.packs;
        let joined = rooms
            .into_iter()
            .filter(|room| room.state() == RoomState::Joined);
        let records: HashMap<_, _> = stream::iter(joined)
            .map(|room| async move { (room.room_id().to_owned(), cache.follow(&room).await) })
            .buffer_unordered(READ_CONCURRENCY)
            .collect()
            .await;
        let known = records.iter();
        let known = known
            .map(|(room_id, record)| (room_id.clone(), contents(record.borrow().known())))
            .collect();
        let rooms: Vec<_> = records.keys().cloned().collect();
        if let Some(request) = cache.rooms.ask(&rooms, Instant::now()) {
            let (core, client) = (self.clone(), client.clone());
            self.spawn(async move {
                let changed = core.inner.packs.rooms.send(&client, request).await;
                core.packs_changed(&client, &changed).await;
                // The cache keeps rooms that somebody follows.
                drop(records);
            });
        }
        known
    }

    /// Something else is known of the packs of `rooms`.
    async fn packs_changed(&self, client: &Client, rooms: &[OwnedRoomId]) {
        if !rooms.is_empty() {
            self.inner.packs.remember(client, rooms).await;
            self.emit(CoreEvent::StickerPacksChanged);
        }
    }

    /// Takes over what sync brought.
    pub(super) fn packs_synced(&self, client: &Client, updates: &RoomUpdates) {
        let changed = self.inner.packs.rooms.synced(updates);
        let left: Vec<_> = updates.left.keys().cloned().collect();
        if changed.is_empty() && left.is_empty() {
            return;
        }
        let known = (left.iter()).filter(|room_id| self.inner.packs.rooms.forget(room_id));
        let was_known = known.count() > 0;
        let (core, client) = (self.clone(), client.clone());
        self.spawn(async move {
            core.inner.packs.forget(&client, &left).await;
            core.packs_changed(&client, &changed).await;
            if was_known {
                core.emit(CoreEvent::StickerPacksChanged);
            }
        });
    }

    /// All packs of a room, read from the server right now.
    pub(crate) async fn load_packs(&self, room: &Room) -> Result<Contents> {
        let client = room.client();
        let cache = &self.inner.packs;
        let _record = cache.follow(room).await;
        let ticket = cache.rooms.ask_again(room.room_id());
        let request = get_state_events::v3::Request::new(room.room_id().to_owned());
        let state = client.send(request).await.map_err(crate::tasks::error);
        let state = state.map(|response| response.room_state);
        let news = |state: &Vec<_>| state.iter().filter_map(News::read).collect::<Vec<_>>();
        let answer = state.as_ref().ok().map(news);
        if (cache.rooms).answer(room.room_id(), ticket, answer, Instant::now()) {
            self.packs_changed(&client, &[room.room_id().to_owned()])
                .await;
        }
        let packs = news(&state?).into_iter().filter_map(|news| match news {
            News::Set {
                key: (_, key),
                content: Some(Pack(content)),
                ..
            } => Some((key, content)),
            _ => None,
        });
        Ok(packs.collect())
    }

    /// The user has changed a pack. Sync says so too, but later.
    pub(crate) async fn pack_sent(
        &self,
        room: &Room,
        key: String,
        event_id: &EventId,
        content: Value,
    ) {
        let cache = &self.inner.packs;
        let _record = cache.follow(room).await;
        let key = (ROOM_EMOTES.to_owned(), key);
        let news = News::Set {
            event_id: Some(event_id.to_string()),
            content: Pack::read(&key, room.own_user_id().as_str(), content),
            key,
        };
        if cache.rooms.hear(room.room_id(), news) {
            self.packs_changed(&room.client(), &[room.room_id().to_owned()])
                .await;
        }
    }

    /// The room is removed from the account.
    pub(super) async fn forget_packs(&self, client: &Client, room_id: &RoomId) {
        self.inner.packs.rooms.forget(room_id);
        self.inner.packs.forget(client, &[room_id.to_owned()]).await;
    }
}
