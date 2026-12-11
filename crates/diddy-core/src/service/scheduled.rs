//! Send later: the commands on `Core` and the task that sends what is due.
//! The rules are in [`crate::scheduled`]; this is the glue to the homeserver
//! (MSC4140 delayed events) and to `scheduled.json`.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use matrix_sdk::ruma::api::FeatureFlag;
use matrix_sdk::ruma::api::client::delayed_events::{
    get_all_delayed_events, update_delayed_event::UpdateAction,
};
use matrix_sdk::ruma::api::client::discovery::get_capabilities;
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, RoomId};
use matrix_sdk::{Client, RoomState};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tracing::{debug, warn};

use super::{Core, CoreFuture};
use crate::events::CoreEvent;
use crate::outgoing::Outgoing;
use crate::scheduled::{
    DELAYED_EVENTS_FEATURE, Route, RouteChoice, RouteInput, RouteReason, ScheduledDraft,
    ScheduledMessage, ScheduledReply, ScheduledRow, ServerDelayed, StoredSchedule, check_send_at,
    choose_route, due_messages, max_delay_exceeded, max_delay_from_capabilities, message_content,
    next_due_in, parse_delayed_events, reconcile_with_server, rows_in_room, server_route_possible,
    was_sent_late,
};

/// How often the server's list is read.
const SERVER_SYNC: Duration = Duration::from_secs(60);
/// The longest single wait of the sender; timers drift while the computer
/// sleeps.
const MAX_WAIT: Duration = Duration::from_secs(30);
/// What a message scheduled on the server may be answered with before the
/// request counts as failed.
const SCHEDULE_TIMEOUT: Duration = Duration::from_secs(20);

/// What the homeserver says about delayed events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ServerSupport {
    supported: bool,
    max_delay_ms: Option<u64>,
}

#[derive(Default)]
struct Data {
    /// The account the records were read for.
    loaded_for: Option<String>,
    records: Vec<ScheduledMessage>,
    /// Messages of this account that wait on the server, scheduled elsewhere.
    others: Vec<ServerDelayed>,
    support: Option<ServerSupport>,
    /// The limit a refusal named, when `/capabilities` does not.
    learned_max_delay_ms: Option<u64>,
}

/// The scheduled messages of the signed-in account.
#[derive(Default)]
pub(super) struct ScheduledState {
    data: Mutex<Data>,
    /// Wakes the sender when a message was added.
    wake: Notify,
}

impl ScheduledState {
    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets everything (signing out, switching accounts).
    pub(super) fn clear(&self) {
        *self.data() = Data::default();
    }

    /// What the server was found to support, if it has been asked. One lock
    /// for both fields: the mutex is not reentrant, and a second lock on the
    /// same thread blocks it for good.
    fn known_support(&self) -> Option<ServerSupport> {
        let data = self.data();
        data.support
            .map(|support| with_learned_limit(support, data.learned_max_delay_ms))
    }

    /// Remembers what the server answered and returns it with the limit a
    /// refusal has named, if the answer has none.
    fn remember_support(&self, support: ServerSupport) -> ServerSupport {
        let mut data = self.data();
        data.support = Some(support);
        with_learned_limit(support, data.learned_max_delay_ms)
    }
}

fn with_learned_limit(mut support: ServerSupport, learned: Option<u64>) -> ServerSupport {
    support.max_delay_ms = support.max_delay_ms.or(learned);
    support
}

/// What the dialog shows before anything is scheduled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoutePreview {
    pub choice: RouteChoice,
    /// Whether "Send from this device instead" is worth offering.
    pub server_possible: bool,
    pub max_delay_ms: Option<u64>,
}

/// A message to send at `send_at_ms`.
#[derive(Clone, Debug)]
pub struct ScheduleRequest {
    pub room_id: String,
    pub message: Outgoing,
    /// The text as it stands in the composer, to put back when editing.
    pub composer_text: String,
    pub reply: Option<ScheduledReply>,
    /// Milliseconds since the epoch.
    pub send_at_ms: u64,
    pub prefer_local: bool,
}

/// Where the message waits and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleOutcome {
    pub route: Route,
    pub reason: RouteReason,
}

fn now_ms() -> u64 {
    MilliSecondsSinceUnixEpoch::now().get().into()
}

fn new_id() -> String {
    use rand::Rng as _;
    format!("{:x}-{:08x}", now_ms(), rand::rng().random::<u32>())
}

impl Core {
    fn scheduled_file(&self) -> std::path::PathBuf {
        self.inner.paths.data_dir().join("scheduled.json")
    }

    /// Reads the records of the signed-in account once.
    fn load_scheduled(&self, client: &Client) {
        let Some(user_id) = client.user_id().map(ToString::to_string) else {
            return;
        };
        let mut data = self.inner.scheduled.data();
        if data.loaded_for.as_deref() == Some(user_id.as_str()) {
            return;
        }
        let text = std::fs::read_to_string(self.scheduled_file()).unwrap_or_default();
        data.records = StoredSchedule::decode(&text, &user_id);
        data.others.clear();
        data.loaded_for = Some(user_id);
    }

    /// Writes the records. Called with the lock held, so two writes cannot
    /// swap places.
    fn save_scheduled(&self, data: &Data) {
        let Some(user_id) = data.loaded_for.as_deref() else {
            return;
        };
        let path = self.scheduled_file();
        let result = StoredSchedule::encode(user_id, &data.records)
            .map_err(anyhow::Error::from)
            .and_then(|text| {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&path, text).map_err(anyhow::Error::from)
            });
        if let Err(err) = result {
            warn!("saving the scheduled messages failed: {err:#}");
        }
    }

    /// Whether the homeserver has delayed events and how far ahead it lets
    /// them be, asked once. A failed question is not remembered.
    async fn server_support(&self, client: &Client) -> ServerSupport {
        if let Some(support) = self.inner.scheduled.known_support() {
            return support;
        }
        let Ok(features) = client.unstable_features().await else {
            return ServerSupport::default();
        };
        let supported = features.contains(&FeatureFlag::from(DELAYED_EVENTS_FEATURE));
        let mut max_delay_ms = None;
        if supported && let Ok(response) = client.send(get_capabilities::v3::Request::new()).await {
            let mut named = serde_json::Map::new();
            for name in ["m.delayed_events", "org.matrix.msc4140.delayed_events"] {
                if let Some(entry) = response.capabilities.get(name) {
                    named.insert(name.to_owned(), entry.into_owned());
                }
            }
            max_delay_ms = max_delay_from_capabilities(&Value::Object(named));
        }
        self.inner.scheduled.remember_support(ServerSupport {
            supported,
            max_delay_ms,
        })
    }

    /// Which way a message for `room_id` at `send_at_ms` would take, for the
    /// dialog.
    pub fn schedule_route_preview(
        &self,
        room_id: String,
        send_at_ms: u64,
        prefer_local: bool,
    ) -> CoreFuture<RoutePreview> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            let support = core.server_support(&client).await;
            let input = RouteInput {
                server_support: support.supported,
                delay_ms: send_at_ms.saturating_sub(now_ms()),
                max_delay_ms: support.max_delay_ms,
                prefer_local,
            };
            let encrypted = room.encryption_state().is_encrypted();
            Ok(RoutePreview {
                choice: choose_route(input, encrypted),
                server_possible: server_route_possible(input, encrypted),
                max_delay_ms: support.max_delay_ms,
            })
        })
    }

    /// Schedules a text message: on the server when it can, otherwise on this
    /// device. Attachments cannot be scheduled.
    pub fn schedule_message(&self, request: ScheduleRequest) -> CoreFuture<ScheduleOutcome> {
        let core = self.clone();
        self.run(async move {
            let now = now_ms();
            if let Some(problem) = check_send_at(request.send_at_ms, now).message() {
                bail!("{problem}");
            }
            let client = core.client().await?;
            core.load_scheduled(&client);
            let room_id = RoomId::parse(&request.room_id)?;
            let room = client.get_room(&room_id).context("unknown room")?;
            if room.state() != RoomState::Joined {
                bail!("You are not in this room.");
            }
            let content = message_content(request.message.clone(), request.reply.as_ref())?;
            let encrypted = room.encryption_state().is_encrypted();
            let delay_ms = request.send_at_ms - now;
            let support = core.server_support(&client).await;
            let choice = choose_route(
                RouteInput {
                    server_support: support.supported,
                    delay_ms,
                    max_delay_ms: support.max_delay_ms,
                    prefer_local: request.prefer_local,
                },
                encrypted,
            );
            let (mut route, mut reason) = (choice.route, choice.reason);
            let mut delay_id = None;
            if route == Route::Server {
                // The SDK encrypts the event now if the room is encrypted.
                let scheduled = tokio::time::timeout(
                    SCHEDULE_TIMEOUT,
                    room.send_raw("m.room.message", content.clone())
                        .into_delayed(Duration::from_millis(delay_ms)),
                )
                .await;
                match scheduled {
                    Ok(Ok(response)) => delay_id = Some(response.delay_id),
                    Ok(Err(err)) => {
                        route = Route::Local;
                        reason = RouteReason::ServerFailed;
                        let body = error_body(&err);
                        if let Some(limit) = body.as_ref().and_then(max_delay_exceeded) {
                            reason = RouteReason::TooFarForServer;
                            // Without a stated limit, this delay is too long.
                            core.inner.scheduled.data().learned_max_delay_ms =
                                Some(limit.unwrap_or(delay_ms.saturating_sub(1)));
                        }
                        warn!("scheduling on the server failed: {err:#}");
                    }
                    Err(_) => {
                        route = Route::Local;
                        reason = RouteReason::ServerFailed;
                        warn!("scheduling on the server timed out");
                    }
                }
            }
            {
                let mut data = core.inner.scheduled.data();
                data.records.push(ScheduledMessage {
                    id: new_id(),
                    room_id: request.room_id,
                    send_at_ms: request.send_at_ms,
                    created_at_ms: now_ms(),
                    route,
                    encrypted_ahead: route == Route::Server && encrypted,
                    delay_id,
                    content,
                    draft: ScheduledDraft {
                        text: request.composer_text,
                        mentions: request.message.mentions.iter().map(Into::into).collect(),
                        reply: request.reply,
                    },
                    reason: Some(reason),
                });
                core.save_scheduled(&data);
            }
            core.inner.scheduled.wake.notify_one();
            Ok(ScheduleOutcome { route, reason })
        })
    }

    /// The scheduled messages of a room, the earliest first: those of this
    /// device and what other devices left on the server. Answers from what is
    /// known; the server's list is read in the background.
    pub fn scheduled_messages(&self, room_id: String) -> CoreFuture<Vec<ScheduledRow>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.load_scheduled(&client);
            let data = core.inner.scheduled.data();
            Ok(rows_in_room(&data.records, &data.others, &room_id))
        })
    }

    /// Cancels a scheduled message.
    pub fn cancel_scheduled(&self, key: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.load_scheduled(&client);
            core.finish_scheduled(&client, &key, UpdateAction::Cancel)
                .await
        })
    }

    /// Sends a scheduled message right away.
    pub fn send_scheduled_now(&self, key: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.load_scheduled(&client);
            let local = core
                .inner
                .scheduled
                .data()
                .records
                .iter()
                .find(|record| record.id == key && record.route == Route::Local)
                .cloned();
            match local {
                Some(local) => {
                    core.send_local(&client, &local).await?;
                    core.forget(&key);
                    Ok(())
                }
                None => {
                    core.finish_scheduled(&client, &key, UpdateAction::Send)
                        .await
                }
            }
        })
    }

    /// Cancels a scheduled message and returns what it said, to put it back in
    /// the composer.
    pub fn take_scheduled_for_edit(&self, key: String) -> CoreFuture<ScheduledDraft> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.load_scheduled(&client);
            let draft = {
                let data = core.inner.scheduled.data();
                let own = data.records.iter().find(|record| record.id == key);
                let elsewhere = data.others.iter().find(|event| event.delay_id == key);
                match (own, elsewhere) {
                    (Some(record), _) => record.draft.clone(),
                    (None, Some(event)) => ScheduledDraft {
                        text: event
                            .content
                            .get("body")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        ..ScheduledDraft::default()
                    },
                    (None, None) => bail!("This scheduled message is already gone."),
                }
            };
            core.finish_scheduled(&client, &key, UpdateAction::Cancel)
                .await?;
            Ok(draft)
        })
    }

    /// Cancels or sends a message that waits on the server, or cancels one
    /// that waits on this device, and forgets it. A message the server no
    /// longer has was already sent or cancelled.
    async fn finish_scheduled(
        &self,
        client: &Client,
        key: &str,
        action: UpdateAction,
    ) -> Result<()> {
        let delay_id = {
            let data = self.inner.scheduled.data();
            let own = data.records.iter().find(|record| record.id == key);
            match own {
                Some(record) if record.route == Route::Local => None,
                Some(record) => Some(record.delay_id.clone().context("no delay id")?),
                None => Some(
                    data.others
                        .iter()
                        .find(|event| event.delay_id == key)
                        .map(|event| event.delay_id.clone())
                        .context("This scheduled message is already gone.")?,
                ),
            }
        };
        if let Some(delay_id) = delay_id
            && let Err(err) = client
                .update_delayed_event(delay_id.clone(), action, None)
                .await
        {
            warn!("updating the delayed event failed: {err:#}");
            // The server forgets a message once it is sent or cancelled;
            // then it is gone for good, and what is on screen is stale.
            if self.server_lost(client, &delay_id).await {
                self.forget(key);
                bail!("The server already sent or cancelled this message.");
            }
            return Err(anyhow!("The server did not accept that: {err}"));
        }
        self.forget(key);
        Ok(())
    }

    /// Whether the server answered with a list that has no `delay_id`.
    async fn server_lost(&self, client: &Client, delay_id: &str) -> bool {
        match self.read_server_list(client).await {
            Ok(list) => !list.iter().any(|event| event.delay_id == delay_id),
            Err(_) => false,
        }
    }

    fn forget(&self, key: &str) {
        let mut data = self.inner.scheduled.data();
        data.records.retain(|record| record.id != key);
        data.others.retain(|event| event.delay_id != key);
        self.save_scheduled(&data);
    }

    async fn read_server_list(&self, client: &Client) -> Result<Vec<ServerDelayed>> {
        let response = client
            .send(get_all_delayed_events::msc4140::Request::new())
            .await?;
        let list: Vec<Value> = response
            .delayed_events
            .iter()
            .filter_map(|event| serde_json::to_value(event).ok())
            .collect();
        Ok(parse_delayed_events(&json!({ "delayed_events": list })))
    }

    /// Compares what this device kept with the server's list. On an error
    /// nothing is dropped.
    async fn sync_scheduled_with_server(&self, client: &Client) {
        let support = self.server_support(client).await;
        if !support.supported {
            return;
        }
        let requested_at = now_ms();
        let list = match self.read_server_list(client).await {
            Ok(list) => list,
            Err(err) => {
                debug!("reading the delayed events failed: {err:#}");
                return;
            }
        };
        let mut data = self.inner.scheduled.data();
        let result = reconcile_with_server(std::mem::take(&mut data.records), &list, requested_at);
        let changed = !result.gone.is_empty();
        data.records = result.keep;
        data.others = result.others;
        if changed {
            self.save_scheduled(&data);
        }
    }

    /// Sends a message of this device through the room's timeline, so it shows
    /// as a local echo and a failed send can be retried.
    async fn send_local(&self, client: &Client, record: &ScheduledMessage) -> Result<()> {
        let room_id = RoomId::parse(&record.room_id)?;
        let joined = client
            .get_room(&room_id)
            .is_some_and(|room| room.state() == RoomState::Joined);
        if !joined {
            bail!("You are no longer in this room.");
        }
        let content: RoomMessageEventContent = serde_json::from_value(record.content.clone())?;
        self.send_content(&room_id, content).await
    }

    /// Sends the messages of this device that are due.
    async fn send_due_scheduled(&self, client: &Client) {
        let now = now_ms();
        // The rooms come from the store at start; before that, wait.
        let synced = !client.joined_rooms().is_empty();
        let due: Vec<ScheduledMessage> = {
            let mut data = self.inner.scheduled.data();
            let due: Vec<ScheduledMessage> = due_messages(&data.records, now)
                .into_iter()
                .cloned()
                .collect();
            if due.is_empty() {
                return;
            }
            let due: Vec<_> = due
                .into_iter()
                .filter(|record| {
                    synced
                        || RoomId::parse(&record.room_id)
                            .ok()
                            .and_then(|id| client.get_room(&id))
                            .is_some()
                })
                .collect();
            data.records
                .retain(|record| !due.iter().any(|sent| sent.id == record.id));
            self.save_scheduled(&data);
            due
        };
        for record in due {
            let room_name = RoomId::parse(&record.room_id)
                .ok()
                .and_then(|id| client.get_room(&id))
                .map_or_else(
                    || "a room".to_owned(),
                    |room| {
                        room.cached_display_name()
                            .map_or_else(|| room.room_id().to_string(), |name| name.to_string())
                    },
                );
            match self.send_local(client, &record).await {
                Ok(()) if was_sent_late(record.send_at_ms, now) => {
                    self.emit(CoreEvent::Notification {
                        room_id: record.room_id.clone(),
                        event_id: String::new(),
                        thread_root: None,
                        sent_ts_ms: 0,
                        title: "Scheduled message sent late".to_owned(),
                        body: format!(
                            "{room_name}: it was due earlier, but Diddy was not running."
                        ),
                        is_highlight: false,
                    });
                }
                Ok(()) => {}
                Err(err) => {
                    warn!("sending a scheduled message failed: {err:#}");
                    self.emit(CoreEvent::Notification {
                        room_id: record.room_id.clone(),
                        event_id: String::new(),
                        thread_root: None,
                        sent_ts_ms: 0,
                        title: "Scheduled message not sent".to_owned(),
                        body: format!("{room_name}: {err}"),
                        is_highlight: false,
                    });
                }
            }
        }
    }

    /// Runs for the signed-in account: sends the local messages when they are
    /// due (on start the overdue ones) and keeps the list in line with the
    /// server's.
    pub(super) async fn watch_scheduled(self, client: Client) {
        self.load_scheduled(&client);
        let mut next_server_sync = tokio::time::Instant::now();
        loop {
            self.send_due_scheduled(&client).await;
            if tokio::time::Instant::now() >= next_server_sync {
                self.sync_scheduled_with_server(&client).await;
                next_server_sync = tokio::time::Instant::now() + SERVER_SYNC;
            }
            let wait = {
                let data = self.inner.scheduled.data();
                next_due_in(&data.records, now_ms())
                    .map_or(MAX_WAIT, |ms| Duration::from_millis(ms.saturating_add(50)))
            }
            .min(MAX_WAIT)
            .min(next_server_sync.saturating_duration_since(tokio::time::Instant::now()))
            // Never spin: a message due now has just been sent or is waiting
            // for the first sync.
            .max(Duration::from_millis(250));
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.inner.scheduled.wake.notified() => {}
            }
        }
    }
}

/// The body of the homeserver's refusal as JSON, if there was one.
fn error_body(err: &matrix_sdk::Error) -> Option<Value> {
    use matrix_sdk::ruma::api::error::ErrorBody;
    match &err.as_client_api_error()?.body {
        ErrorBody::Standard(body) => serde_json::to_value(body).ok(),
        ErrorBody::Json(value) => Some(value.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asked a second time, this used to lock the mutex twice and hang every
    /// worker of the runtime that came to the scheduled messages.
    #[test]
    fn known_support_can_be_asked_again_and_again() {
        let state = ScheduledState::default();
        assert_eq!(state.known_support(), None);
        // A server that names no limit, the usual case.
        let unlimited = ServerSupport {
            supported: false,
            max_delay_ms: None,
        };
        assert_eq!(state.remember_support(unlimited), unlimited);
        assert_eq!(state.known_support(), Some(unlimited));
        assert_eq!(state.known_support(), Some(unlimited));
    }

    #[test]
    fn a_limit_learned_from_a_refusal_fills_in_a_missing_one() {
        let state = ScheduledState::default();
        state.data().learned_max_delay_ms = Some(1000);
        let support = |max_delay_ms| ServerSupport {
            supported: true,
            max_delay_ms,
        };
        assert_eq!(state.remember_support(support(None)), support(Some(1000)));
        assert_eq!(state.known_support(), Some(support(Some(1000))));
        // What the server states wins.
        assert_eq!(
            state.remember_support(support(Some(5000))),
            support(Some(5000))
        );
    }
}
