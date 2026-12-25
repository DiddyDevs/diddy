//! Asks the server what the bots of a room announced and keeps it up to date;
//! the rules are in [`crate::bot_announcements`].

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::client::sync::sync_events::msc4186;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::presence::PresenceState;
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::sync::{JoinedRoomUpdate, RoomUpdates, State};
use matrix_sdk::{Client, Room, RoomState};
use tokio::sync::watch;
use tracing::warn;

use super::{Core, CoreFuture};
use crate::bot_announcements::{BOT_EVENT, News, Record, RoomBots};
use crate::bot_commands::{BotCommandList, COMMANDS_EVENT};
use crate::tasks::time::{Instant, timeout};

/// The sliding sync connection of the requests made here. The SDK has its own
/// for the room list and encryption, which this one leaves alone.
const CONNECTION: &str = "diddy-bots";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a list that is read only once waits for the bots.
const ONCE_TIMEOUT: Duration = Duration::from_secs(5);
/// With more rooms than this, those nobody looks at are forgotten.
const ROOMS_LIMIT: usize = 128;

/// The bots of the rooms that were looked at in this session.
#[derive(Default)]
pub(super) struct BotCache(Mutex<Rooms>);

#[derive(Default)]
struct Rooms {
    /// Whoever looks at a room holds a receiver.
    records: HashMap<OwnedRoomId, watch::Sender<Record>>,
    /// Requests so far, in all rooms.
    tickets: u64,
}

impl Rooms {
    fn drop_unwatched(&mut self) {
        self.records.retain(|_, record| record.receiver_count() > 0);
    }
}

impl BotCache {
    fn lock(&self) -> MutexGuard<'_, Rooms> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn follow(&self, room_id: &RoomId) -> watch::Receiver<Record> {
        let mut rooms = self.lock();
        if rooms.records.len() >= ROOMS_LIMIT && !rooms.records.contains_key(room_id) {
            rooms.drop_unwatched();
        }
        let record = rooms.records.entry(room_id.to_owned()).or_default();
        record.subscribe()
    }

    /// What is known already, without asking the server.
    pub(super) fn known(&self, room_id: &RoomId) -> RoomBots {
        let rooms = self.lock();
        let record = rooms.records.get(room_id);
        record.map_or_else(RoomBots::default, |record| record.borrow().bots().clone())
    }

    /// The number of the request to make, if there is one to make.
    fn ask(&self, room_id: &RoomId, now: Instant) -> Option<u64> {
        let mut rooms = self.lock();
        rooms.tickets += 1;
        let ticket = rooms.tickets;
        let record = rooms.records.get(room_id)?;
        record
            .send_if_modified(|record| record.ask(ticket, now))
            .then_some(ticket)
    }

    fn answer(&self, room_id: &RoomId, ticket: u64, answer: Option<Vec<News>>, now: Instant) {
        if let Some(record) = self.lock().records.get(room_id) {
            record.send_modify(|record| record.answer(ticket, answer, now));
        }
    }

    /// Takes over what sync brought.
    pub(super) fn synced(&self, updates: &RoomUpdates) {
        for (room_id, record) in &self.lock().records {
            if let Some(joined) = updates.joined.get(room_id) {
                let gap = joined.timeline.limited;
                let news = news(joined);
                if gap || !news.is_empty() {
                    record.send_modify(|record| {
                        if gap {
                            record.miss();
                        }
                        news.into_iter().for_each(|news| record.hear(news));
                    });
                }
            } else if updates.iter_all_room_ids().any(|id| id == room_id) {
                record.send_modify(Record::miss);
            }
        }
    }

    /// Updates of sync were lost.
    pub(super) fn missed_updates(&self) {
        for record in self.lock().records.values() {
            record.send_modify(Record::miss);
        }
    }

    /// The rooms somebody looks at and the server has to be asked about.
    fn wanted(&self, now: Instant) -> Vec<OwnedRoomId> {
        self.lock()
            .records
            .iter()
            .filter(|(_, record)| record.receiver_count() > 0 && record.borrow().is_wanting(now))
            .map(|(room_id, _)| room_id.clone())
            .collect()
    }

    pub(super) fn drop_unwatched(&self) {
        self.lock().drop_unwatched();
    }

    pub(super) fn clear(&self) {
        self.lock().records.clear();
    }
}

/// The events about bots, in the order in which they hold.
fn news(joined: &JoinedRoomUpdate) -> Vec<News> {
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

/// Asks for the announcements in the room and nothing else. `GET /state` has
/// them too, with every member of the room; sliding sync is the one request
/// that can name event types without knowing the state keys. The SDK does not
/// see the answer: it holds no timeline and is not where its own sync stands.
async fn fetch(room: &Room) -> Result<Vec<News>> {
    let mut subscription = msc4186::request::RoomSubscription::default();
    subscription.required_state = [BOT_EVENT, COMMANDS_EVENT]
        .map(|kind| (StateEventType::from(kind), "*".to_owned()))
        .to_vec();
    let mut request = msc4186::Request::new();
    request.conn_id = Some(CONNECTION.to_owned());
    request.timeout = Some(Duration::ZERO);
    // Which does not show the user as offline, but leaves the presence alone.
    request.set_presence = PresenceState::Offline;
    request
        .room_subscriptions
        .insert(room.room_id().to_owned(), subscription);
    let mut response = room
        .client()
        .send(request)
        .with_request_config(RequestConfig::short_retry().timeout(REQUEST_TIMEOUT))
        .await
        .map_err(crate::tasks::error)?;
    let found = response
        .rooms
        .remove(room.room_id())
        .context("the server's answer is without the room")?;
    Ok(found.required_state.iter().filter_map(News::read).collect())
}

impl Core {
    /// The bots of a room from now on, as long as the receiver is kept.
    pub(super) fn follow_bots(&self, room: &Room) -> watch::Receiver<Record> {
        let record = self.inner.bots.follow(room.room_id());
        self.ask_for_bots(room);
        record
    }

    /// Asks the server about the room's bots, unless they are known, it is
    /// being asked, or it did not answer a moment ago.
    fn ask_for_bots(&self, room: &Room) {
        if room.state() != RoomState::Joined {
            return;
        }
        let Some(ticket) = self.inner.bots.ask(room.room_id(), Instant::now()) else {
            return;
        };
        let (core, room) = (self.clone(), room.clone());
        self.spawn(async move {
            let answer = fetch(&room)
                .await
                .inspect_err(|err| warn!("loading the bots of a room failed: {err:#}"))
                .ok();
            (core.inner.bots).answer(room.room_id(), ticket, answer, Instant::now());
        });
    }

    /// After a sync response: asks again about the rooms on screen that lack
    /// something, because the response left it out or the server did not answer.
    pub(super) fn ask_for_missed_bots(&self, client: &Client) {
        for room_id in self.inner.bots.wanted(Instant::now()) {
            if let Some(room) = client.get_room(&room_id) {
                self.ask_for_bots(&room);
            }
        }
    }

    /// The commands the bots of the room announced (`dev.diddy.commands`). If
    /// the server does not answer, those that are known.
    pub fn bot_commands(&self, room_id: String) -> CoreFuture<Vec<BotCommandList>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            Ok(core.settled_bots(&room).await?.commands())
        })
    }

    /// The bots of a room that may not be the open one, for a list that is
    /// read only once. A slow server holds it up for a moment at most.
    pub(super) async fn bots_once(&self, room: &Room) -> RoomBots {
        match timeout(ONCE_TIMEOUT, self.settled_bots(room)).await {
            Ok(Ok(bots)) => bots,
            _ => self.inner.bots.known(room.room_id()),
        }
    }

    /// The bots of the room once the server has answered, or those that are
    /// known if it does not.
    async fn settled_bots(&self, room: &Room) -> Result<RoomBots> {
        let mut record = self.follow_bots(room);
        loop {
            let record = record
                .wait_for(|record| !record.is_asking())
                .await
                .context("the session has ended")?;
            if room.state() != RoomState::Joined || !record.is_wanting(Instant::now()) {
                return Ok(record.bots().clone());
            }
            // Something was missed while the server was asked.
            drop(record);
            self.ask_for_bots(room);
        }
    }
}
