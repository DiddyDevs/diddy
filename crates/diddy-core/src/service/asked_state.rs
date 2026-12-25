//! Asks the server for the state events that sync does not bring by itself and
//! keeps them up to date; the rules are in [`crate::asked_state`].

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::Result;
use matrix_sdk::Client;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::client::sync::sync_events::msc4186;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::presence::PresenceState;
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::sync::{JoinedRoomUpdate, RoomUpdates, State};
use tokio::sync::watch;
use tracing::warn;

use crate::asked_state::{Content, Known, News, Record};
use crate::tasks::time::Instant;

/// The sliding sync connection of the requests made here. The SDK has its own
/// for the room list and encryption, which this one leaves alone.
const CONNECTION: &str = "diddy-state";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// With more rooms than this, those nobody looks at are forgotten.
const ROOMS_LIMIT: usize = 128;

/// What is known of the rooms that were looked at in this session.
pub(super) struct StateCache<C>(Mutex<Rooms<C>>);

struct Rooms<C> {
    /// Whoever looks at a room holds a receiver.
    records: HashMap<OwnedRoomId, watch::Sender<Record<C>>>,
    /// Requests so far.
    tickets: u64,
}

/// What the server is asked about at once.
pub(super) struct Request {
    ticket: u64,
    rooms: Vec<OwnedRoomId>,
}

impl<C> Default for StateCache<C> {
    fn default() -> Self {
        Self(Mutex::new(Rooms {
            records: HashMap::new(),
            tickets: 0,
        }))
    }
}

impl<C> Rooms<C> {
    fn drop_unwatched(&mut self) {
        self.records.retain(|_, record| record.receiver_count() > 0);
    }

    fn next_ticket(&mut self) -> u64 {
        self.tickets += 1;
        self.tickets
    }
}

impl<C: Content> StateCache<C> {
    fn lock(&self) -> MutexGuard<'_, Rooms<C>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The record of a room somebody has looked at.
    pub(super) fn get(&self, room_id: &RoomId) -> Option<watch::Receiver<Record<C>>> {
        let rooms = self.lock();
        rooms.records.get(room_id).map(watch::Sender::subscribe)
    }

    /// The record of a room, a new one with what is `known` from before if
    /// there is none.
    pub(super) fn follow(&self, room_id: &RoomId, known: Known<C>) -> watch::Receiver<Record<C>> {
        let mut rooms = self.lock();
        if rooms.records.len() >= ROOMS_LIMIT && !rooms.records.contains_key(room_id) {
            rooms.drop_unwatched();
        }
        let record = rooms.records.entry(room_id.to_owned());
        record
            .or_insert_with(|| watch::Sender::new(Record::from(known)))
            .subscribe()
    }

    /// What is known already, without asking the server.
    pub(super) fn known(&self, room_id: &RoomId) -> Known<C> {
        let record = self.get(room_id);
        record.map_or_else(Known::default, |record| record.borrow().known().clone())
    }

    /// What to ask the server about, if there is anything among `rooms`.
    pub(super) fn ask(&self, rooms: &[OwnedRoomId], now: Instant) -> Option<Request> {
        let mut cache = self.lock();
        let ticket = cache.next_ticket();
        let ask = |room_id: &&OwnedRoomId| {
            let record = cache.records.get(*room_id);
            record.is_some_and(|record| record.send_if_modified(|it| it.ask(ticket, now)))
        };
        let rooms: Vec<_> = rooms.iter().filter(ask).cloned().collect();
        (!rooms.is_empty()).then_some(Request { ticket, rooms })
    }

    /// The number of a request that is made in any case, for the state of one
    /// room as it is now.
    pub(super) fn ask_again(&self, room_id: &RoomId) -> u64 {
        let mut cache = self.lock();
        let ticket = cache.next_ticket();
        if let Some(record) = cache.records.get(room_id) {
            record.send_modify(|record| record.ask_again(ticket));
        }
        ticket
    }

    /// Sends the request and takes the answer over. Returns the rooms it
    /// changed something in.
    pub(super) async fn send(&self, client: &Client, request: Request) -> Vec<OwnedRoomId> {
        let Request { ticket, mut rooms } = request;
        let mut answers = match fetch(client, &rooms).await {
            Ok(answers) => answers,
            Err(err) => {
                warn!("asking for {:?} failed: {err:#}", C::TYPES);
                HashMap::new()
            }
        };
        let now = Instant::now();
        rooms.retain(|room_id| self.answer(room_id, ticket, answers.remove(room_id), now));
        rooms
    }

    /// See [`Record::answer`]. Returns whether it changed something.
    pub(super) fn answer(
        &self,
        room_id: &RoomId,
        ticket: u64,
        answer: Option<Vec<News<C>>>,
        now: Instant,
    ) -> bool {
        let rooms = self.lock();
        let record = rooms.records.get(room_id);
        record.is_some_and(|it| change(it, |record| record.answer(ticket, answer, now)))
    }

    /// Takes over an event that sync has not brought yet. Returns whether it
    /// changed something.
    pub(super) fn hear(&self, room_id: &RoomId, news: News<C>) -> bool {
        let rooms = self.lock();
        let record = rooms.records.get(room_id);
        record.is_some_and(|it| change(it, |record| record.hear(news)))
    }

    /// Takes over what sync brought. Returns the rooms it changed something in.
    pub(super) fn synced(&self, updates: &RoomUpdates) -> Vec<OwnedRoomId> {
        let mut changed = Vec::new();
        for (room_id, record) in &self.lock().records {
            if let Some(joined) = updates.joined.get(room_id) {
                let gap = joined.timeline.limited;
                let news = news(joined);
                if !gap && news.is_empty() {
                    continue;
                }
                let is_changed = change(record, |record| {
                    if gap {
                        record.miss();
                    }
                    news.into_iter().for_each(|news| record.hear(news));
                });
                if is_changed {
                    changed.push(room_id.clone());
                }
            } else if updates.iter_all_room_ids().any(|id| id == room_id) {
                record.send_modify(Record::miss);
            }
        }
        changed
    }

    /// Updates of sync were lost.
    pub(super) fn missed_updates(&self) {
        for record in self.lock().records.values() {
            record.send_modify(Record::miss);
        }
    }

    /// The rooms somebody looks at and the server has to be asked about.
    pub(super) fn wanted(&self, now: Instant) -> Vec<OwnedRoomId> {
        self.lock()
            .records
            .iter()
            .filter(|(_, record)| record.receiver_count() > 0 && record.borrow().is_wanting(now))
            .map(|(room_id, _)| room_id.clone())
            .collect()
    }

    /// Returns whether there was a record of the room.
    pub(super) fn forget(&self, room_id: &RoomId) -> bool {
        self.lock().records.remove(room_id).is_some()
    }

    pub(super) fn drop_unwatched(&self) {
        self.lock().drop_unwatched();
    }

    pub(super) fn clear(&self) {
        self.lock().records.clear();
    }
}

/// Returns whether something else is known afterwards.
fn change<C: Content>(
    record: &watch::Sender<Record<C>>,
    change: impl FnOnce(&mut Record<C>),
) -> bool {
    let mut changed = false;
    record.send_modify(|record| {
        let before = record.known().clone();
        change(record);
        changed = before != *record.known();
    });
    changed
}

/// The events of these types, in the order in which they hold.
fn news<C: Content>(joined: &JoinedRoomUpdate) -> Vec<News<C>> {
    let (before, after) = match &joined.state {
        State::Before(state) => (state.as_slice(), &[][..]),
        State::After(state) => (&[][..], state.as_slice()),
    };
    let timeline = joined.timeline.events.iter();
    (before.iter().filter_map(News::read))
        .chain(timeline.filter_map(|event| News::read(event.raw())))
        .chain(after.iter().filter_map(News::read))
        .collect()
}

/// Asks for the events of these types in `rooms` and nothing else. `GET /state`
/// has them too, for one room at a time and with every member of it; sliding
/// sync is the one request that can name event types without knowing the state
/// keys. The SDK does not see the answer: it holds no timeline and is not where
/// its own sync stands. A room the server says nothing about is not in it.
async fn fetch<C: Content>(
    client: &Client,
    rooms: &[OwnedRoomId],
) -> Result<HashMap<OwnedRoomId, Vec<News<C>>>> {
    let mut subscription = msc4186::request::RoomSubscription::default();
    let types = C::TYPES.iter();
    subscription.required_state = types
        .map(|kind| (StateEventType::from(*kind), "*".to_owned()))
        .collect();
    let mut request = msc4186::Request::new();
    request.conn_id = Some(CONNECTION.to_owned());
    request.timeout = Some(Duration::ZERO);
    // Which does not show the user as offline, but leaves the presence alone.
    request.set_presence = PresenceState::Offline;
    request.room_subscriptions = rooms
        .iter()
        .map(|room_id| (room_id.clone(), subscription.clone()))
        .collect();
    let response = client
        .send(request)
        .with_request_config(RequestConfig::short_retry().timeout(REQUEST_TIMEOUT))
        .await
        .map_err(crate::tasks::error)?;
    let rooms = response.rooms.into_iter();
    Ok(rooms
        .map(|(room_id, room)| {
            let news = room.required_state.iter().filter_map(News::read);
            (room_id, news.collect())
        })
        .collect())
}
