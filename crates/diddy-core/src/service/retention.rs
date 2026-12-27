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
/// How long a list waits for the server about a room nothing is known about,
/// so that it does not show expired messages: nothing would take them away.
const FIRST_ANSWER: Duration = Duration::from_secs(3);
/// An answer or a request this young is as good as a new one for what asks
/// anew when it opens.
const JUST_NOW: Duration = REQUEST_TIMEOUT;

/// Upper bound on cached room retention entries to prevent unbounded growth.
const RETENTION_CACHE_LIMIT: usize = 128;

/// What the server said last about a room.
#[derive(Clone, Debug)]
struct Answer {
    ticket: u64,
    at: Instant,
    content: Value,
}

/// The newest request about a room, while it has no answer.
#[derive(Clone, Debug)]
struct Open<W> {
    ticket: u64,
    at: Instant,
    /// For who waits for the same answer.
    waiter: W,
}

/// What is known of the rooms and what the server is being asked. Requests
/// have a ticket, numbered in the order they are sent: answers can arrive in
/// another one.
#[derive(Clone, Debug)]
struct Rooms<W> {
    answers: HashMap<OwnedRoomId, Answer>,
    open: HashMap<OwnedRoomId, Open<W>>,
    tickets: u64,
}

impl<W> Default for Rooms<W> {
    fn default() -> Self {
        Self {
            answers: HashMap::new(),
            open: HashMap::new(),
            tickets: 0,
        }
    }
}

impl<W> Rooms<W> {
    /// The content, if it is younger than `max_age`.
    fn fresh(&self, room_id: &RoomId, max_age: Duration, now: Instant) -> Option<&Value> {
        let answer = self.answers.get(room_id)?;
        (now.saturating_duration_since(answer.at) < max_age).then_some(&answer.content)
    }

    fn next_ticket(&mut self) -> u64 {
        self.tickets += 1;
        self.tickets
    }

    /// The request to wait for instead of sending another one, if it is
    /// younger than `max_age`: the answer to an older one may be from before
    /// what the caller has heard.
    fn join(&self, room_id: &RoomId, max_age: Duration, now: Instant) -> Option<&W> {
        let open = self.open.get(room_id)?;
        (now.saturating_duration_since(open.at) < max_age).then_some(&open.waiter)
    }

    /// Notes that a request is sent, and returns its ticket.
    fn ask(&mut self, room_id: &RoomId, waiter: W, now: Instant) -> u64 {
        let ticket = self.next_ticket();
        let at = now;
        self.open
            .insert(room_id.to_owned(), Open { ticket, at, waiter });
        ticket
    }

    /// The request is over, with an answer or without.
    fn close(&mut self, room_id: &RoomId, ticket: u64) {
        let is_newest = |open: &Open<W>| open.ticket == ticket;
        if self.open.get(room_id).is_some_and(is_newest) {
            self.open.remove(room_id);
        }
    }

    /// Takes over what a request brought, unless a later one was faster.
    fn answer(&mut self, room_id: &RoomId, ticket: u64, content: Value, now: Instant) -> bool {
        let known = self.answers.get(room_id);
        if known.is_some_and(|known| known.ticket > ticket) {
            return false;
        }
        if known.is_none() && self.answers.len() >= RETENTION_CACHE_LIMIT {
            self.answers
                .retain(|_, answer| now.saturating_duration_since(answer.at) < MAX_AGE);
            if self.answers.len() >= RETENTION_CACHE_LIMIT
                && let Some(oldest) = self
                    .answers
                    .iter()
                    .min_by_key(|(_, answer)| answer.at)
                    .map(|(id, _)| id.clone())
            {
                self.answers.remove(&oldest);
            }
        }
        let at = now;
        let answer = Answer {
            ticket,
            at,
            content,
        };
        self.answers.insert(room_id.to_owned(), answer);
        true
    }

    /// Whoever waits for a request still hears of its end.
    fn clear(&mut self) {
        self.answers.clear();
        self.open.clear();
    }
}

/// How far a request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    Open,
    Answered,
    Failed,
}

/// What the server said last, per room, and the requests on their way.
#[derive(Clone, Default)]
pub(crate) struct RetentionCache(Arc<Shared>);

#[derive(Default)]
struct Shared {
    rooms: StdMutex<Rooms<watch::Receiver<Progress>>>,
    /// Held while an answer is kept, so that the store ends with the same one
    /// as the memory.
    keeping: tokio::sync::Mutex<()>,
}

impl RetentionCache {
    fn lock(&self) -> MutexGuard<'_, Rooms<watch::Receiver<Progress>>> {
        self.0.rooms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The content, if it is younger than `max_age`.
    fn fresh(&self, room_id: &RoomId, max_age: Duration) -> Option<Value> {
        let rooms = self.lock();
        rooms.fresh(room_id, max_age, Instant::now()).cloned()
    }

    fn next_ticket(&self) -> u64 {
        self.lock().next_ticket()
    }

    pub(crate) fn clear(&self) {
        self.lock().clear();
    }

    /// What the server said last, however long ago, without asking it.
    async fn known(&self, room: &Room) -> Option<Value> {
        match self.fresh(room.room_id(), Duration::MAX) {
            Some(content) => Some(content),
            None => stored(room).await,
        }
    }

    /// Asks the server, unless a request younger than `max_age` is on its way.
    /// It goes on when nobody waits for it, for the next time.
    fn ask(&self, room: &Room, max_age: Duration) -> watch::Receiver<Progress> {
        let (tx, rx) = watch::channel(Progress::Open);
        let ticket = {
            let mut rooms = self.lock();
            let now = Instant::now();
            if let Some(request) = rooms.join(room.room_id(), max_age, now) {
                return request.clone();
            }
            rooms.ask(room.room_id(), rx.clone(), now)
        };
        let (cache, room) = (self.clone(), room.clone());
        crate::tasks::spawn(async move {
            let progress = match fetch(&cache, &room, ticket).await {
                Ok(_) => Progress::Answered,
                Err(err) => {
                    warn!("reading the room's message retention failed: {err:#}");
                    Progress::Failed
                }
            };
            cache.lock().close(room.room_id(), ticket);
            // Nobody may wait for it.
            let _ = tx.send(progress);
        });
        rx
    }

    /// Asks the server if what it said is older than `max_age`. Returns
    /// whether it is young enough now.
    async fn refresh(&self, room: &Room, max_age: Duration) -> bool {
        self.fresh(room.room_id(), max_age).is_some()
            || answered(&mut self.ask(room, max_age)).await
    }

    /// What is known already, while the server is asked for the next time. Of
    /// a room nothing is known about its answer, if it comes soon.
    async fn known_while_asking(&self, room: &Room, max_age: Duration) -> Option<Value> {
        let mut request = self.ask(room, max_age);
        if let Some(content) = self.known(room).await {
            return Some(content);
        }
        let _ = crate::tasks::time::timeout(FIRST_ANSWER, answered(&mut request)).await;
        self.known(room).await
    }
}

/// Waits for the end of a request. Returns whether the server answered it.
async fn answered(request: &mut watch::Receiver<Progress>) -> bool {
    let end = request
        .wait_for(|progress| *progress != Progress::Open)
        .await;
    end.is_ok_and(|progress| *progress == Progress::Answered)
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

/// Keeps what the request `ticket` brought, unless a later one was faster.
async fn remember(cache: &RetentionCache, room: &Room, ticket: u64, content: &Value) {
    let _keeping = cache.0.keeping.lock().await;
    let is_news = {
        let mut rooms = cache.lock();
        rooms.answer(room.room_id(), ticket, content.clone(), Instant::now())
    };
    if !is_news {
        return;
    }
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
async fn fetch(cache: &RetentionCache, room: &Room, ticket: u64) -> Result<Value> {
    let (status, body) = send(&room.client(), Method::GET, room.room_id(), None).await?;
    let content = read_answer(status, body)?;
    remember(cache, room, ticket, &content).await;
    Ok(content)
}

fn hide_after(content: &Value) -> Option<u64> {
    Retention::from_content(content).hide_after()
}

/// Whether what arrived about a room may have changed its retention event: it
/// is in there, or something was left out.
fn may_change_retention(update: &Result<RoomUpdate, RecvError>) -> bool {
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
    /// Messages of the room sent before this are not shown, for the lists that
    /// are loaded on demand. See [`retention::is_expired`]. What is known of
    /// the room is there at once; only a room that was never asked about waits
    /// for the server.
    pub(crate) async fn retention_cutoff(&self, room: &Room) -> Option<u64> {
        let cache = self.retention_cache();
        let content = match cache.fresh(room.room_id(), MAX_AGE) {
            Some(content) => content,
            None => cache.known_while_asking(room, MAX_AGE).await?,
        };
        retention::cutoff(retention::now_ms(), hide_after(&content))
    }

    /// Has the server asked while the caller does something else before
    /// [`Core::retention_cutoff`].
    pub(crate) fn prepare_retention(&self, room: &Room) {
        let cache = self.retention_cache();
        if cache.fresh(room.room_id(), MAX_AGE).is_none() {
            cache.ask(room, MAX_AGE);
        }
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
        let cache = self.retention_cache();
        // From the server, so a change that has not arrived is not overwritten.
        let current = fetch(cache, room, cache.next_ticket())
            .await
            .context(failed)?;
        let next = retention::content_with_max_lifetime(&current, max);
        // A room without the event stays without one.
        if next == current || (current.is_null() && max.is_none()) {
            return Ok(());
        }
        // The answer to what was asked before this does not know of it.
        let ticket = cache.next_ticket();
        let (status, answer) = send(&room.client(), Method::PUT, room.room_id(), Some(&next))
            .await
            .context(failed)?;
        if !status.is_success() {
            let why = answer["error"].as_str().unwrap_or(status.as_str());
            bail!("{failed} {why}");
        }
        remember(cache, room, ticket, &next).await;
        Ok(())
    }

    /// The age at which the room's messages are hidden, as far as it is known.
    /// Of a room nothing is known about the server is asked, for the next time.
    pub(crate) async fn expected_retention(&self, room: &Room) -> Option<u64> {
        let cache = self.retention_cache();
        if let Some(content) = cache.known(room).await {
            return hide_after(&content);
        }
        cache.ask(room, MAX_AGE);
        None
    }

    /// The age at which the room's messages are hidden, kept up to date while
    /// the receiver lives. What is known already is there at once. A room seen
    /// for the first time does not wait for the server: its messages would
    /// wait with it, for a limit that hardly any room has.
    pub(crate) async fn watch_retention(&self, room: Room) -> watch::Receiver<Option<u64>> {
        self.follow_retention(room, MAX_AGE, hide_after).await
    }

    /// How long the room says its messages are kept, for its settings: what is
    /// known at once, then what the server says now. `None` says that it did
    /// not answer, so a room nothing is known about waits a moment for it.
    pub(crate) async fn watch_retention_setting(
        &self,
        room: Room,
    ) -> watch::Receiver<Option<Retention>> {
        let cache = self.retention_cache();
        cache.known_while_asking(&room, JUST_NOW).await;
        let read = |content: &Value| Some(Retention::from_content(content));
        self.follow_retention(room, JUST_NOW, read).await
    }

    /// What `read` finds in the room's event, as it is known and from then on
    /// while the receiver lives. The server is asked at once if what it said
    /// is older than `max_age`.
    async fn follow_retention<T>(
        &self,
        room: Room,
        max_age: Duration,
        read: fn(&Value) -> Option<T>,
    ) -> watch::Receiver<Option<T>>
    where
        T: Copy + PartialEq + Send + Sync + 'static,
    {
        // Subscribed before the first read, so no change falls in between.
        let mut updates = room.client().subscribe_to_room_updates(room.room_id());
        let cache = self.retention_cache().clone();
        let ask = cache.fresh(room.room_id(), max_age).is_none();
        let known = cache.known(&room).await;
        let (tx, rx) = watch::channel(known.as_ref().and_then(read));
        self.spawn(async move {
            let refresh = async {
                let mut wait = if ask { Duration::ZERO } else { MAX_AGE };
                // Only what the first look needs may come from an earlier request.
                let mut max_age = max_age;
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
                                    max_age = Duration::ZERO;
                                    break;
                                }
                            }
                        }
                    }
                    let answered = cache.refresh(&room, max_age).await;
                    let known = cache.known(&room).await;
                    let next = known.as_ref().and_then(read);
                    tx.send_if_modified(|shown| std::mem::replace(shown, next) != next);
                    wait = if answered { MAX_AGE } else { RETRY_AFTER };
                    max_age = Duration::ZERO;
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
    use super::super::test_homeserver::{Homeserver, sign_in, until};
    use super::*;
    use crate::events::CoreEvent;
    use matrix_sdk::ruma::room_id;
    use matrix_sdk::test_utils::wiremock::matchers::{method, path_regex};
    use matrix_sdk::test_utils::wiremock::{
        Mock, MockGuard, MockServer, Request, ResponseTemplate,
    };
    use serde_json::json;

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
        let mut rooms = Rooms::<()>::default();
        let now = Instant::now();
        for i in 0..(RETENTION_CACHE_LIMIT + 32) {
            let id = OwnedRoomId::try_from(format!("!r{i}:example.org")).unwrap();
            let ticket = rooms.ask(&id, (), now);
            assert!(rooms.answer(&id, ticket, json!({"max_lifetime": i}), now));
        }
        assert!(rooms.answers.len() <= RETENTION_CACHE_LIMIT);
        rooms.clear();
        assert!(rooms.answers.is_empty() && rooms.open.is_empty());
    }

    #[test]
    fn a_young_request_is_shared_until_it_ends() {
        let room = room_id!("!a:example.org");
        let mut rooms = Rooms::default();
        let start = Instant::now();
        let first = rooms.ask(room, "first", start);
        let later = start + Duration::from_secs(2);
        assert_eq!(rooms.join(room, MAX_AGE, later), Some(&"first"));
        assert_eq!(rooms.join(room, Duration::from_secs(1), later), None);
        assert_eq!(rooms.join(room, Duration::ZERO, start), None);
        assert_eq!(rooms.join(room_id!("!b:example.org"), MAX_AGE, later), None);

        // The end of a request that was replaced is not the end of its successor.
        let second = rooms.ask(room, "second", later);
        rooms.close(room, first);
        assert_eq!(rooms.join(room, MAX_AGE, later), Some(&"second"));
        rooms.close(room, second);
        assert_eq!(rooms.join(room, MAX_AGE, later), None);
    }

    #[test]
    fn a_late_answer_does_not_replace_a_newer_one() {
        let room = room_id!("!a:example.org");
        let mut rooms = Rooms::default();
        let now = Instant::now();
        let first = rooms.ask(room, (), now);
        let second = rooms.ask(room, (), now);
        assert!(rooms.answer(room, second, json!({"max_lifetime": 2}), now));
        assert!(!rooms.answer(room, first, Value::Null, now));
        let known = rooms.fresh(room, MAX_AGE, now);
        assert_eq!(known, Some(&json!({"max_lifetime": 2})));
    }

    const ROOM: &str = "!room:x.org";
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    /// What the server says about the room's event while the guard lives. It
    /// takes a moment, so that requests can overlap.
    async fn says(server: &MockServer, content: Value) -> MockGuard {
        let answer = ResponseTemplate::new(200).set_body_json(content);
        Mock::given(method("GET"))
            .and(path_regex(r"/state/m\.room\.retention/$"))
            .respond_with(answer.set_delay(Duration::from_millis(500)))
            .with_priority(1)
            .mount_as_scoped(server)
            .await
    }

    async fn requests(server: &MockServer) -> usize {
        let requests = server.received_requests().await.unwrap();
        let is_about_retention = |request: &&Request| request.url.path().contains(RETENTION_EVENT);
        requests.iter().filter(is_about_retention).count()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lists_ask_once_and_then_answer_from_the_store() {
        let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
        let limited = says(&server, json!({"max_lifetime": DAY_MS})).await;
        let client = sign_in(&homeserver, &core, &server, &events).await;
        let room = client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap();

        // Nobody knows the room yet, so all of them wait for the one answer.
        let lists = (0..5).map(|_| core.retention_cutoff(&room));
        let cutoffs = futures_util::future::join_all(lists).await;
        assert!(cutoffs.iter().all(Option::is_some), "{cutoffs:?}");
        assert_eq!(requests(&server).await, 1);

        // As after a restart, and the limit was lifted meanwhile.
        core.retention_cache().clear();
        drop(limited);
        let _unlimited = says(&server, json!({})).await;
        assert!(core.retention_cutoff(&room).await.is_some());
        until("the new answer counts", async || {
            core.retention_cutoff(&room).await.is_none()
        })
        .await;
        assert_eq!(requests(&server).await, 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn room_settings_show_what_is_known_and_then_what_the_server_says() {
        let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
        let limited = says(&server, json!({"max_lifetime": DAY_MS})).await;
        let client = sign_in(&homeserver, &core, &server, &events).await;
        let room = client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap();
        assert!(core.retention_cutoff(&room).await.is_some());
        core.retention_cache().clear();
        drop(limited);
        let _unlimited = says(&server, json!({})).await;

        let _watch = core.watch_room_settings(ROOM.to_owned());
        let shown = |event: CoreEvent| match event {
            CoreEvent::RoomSettings(settings) => Some(settings.retention),
            _ => None,
        };
        let first = events.wait("the settings", shown).await;
        assert_eq!(first, Some(Retention::Lifetime(DAY_MS)));
        events
            .wait("the server's answer", |event| {
                shown(event).filter(|retention| *retention == Some(Retention::Unlimited))
            })
            .await;
    }
}

#[cfg(test)]
mod spec;
