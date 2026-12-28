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
use matrix_sdk::ruma::{EventId, MilliSecondsSinceUnixEpoch, RoomId, TransactionId};
use matrix_sdk::{Client, Room, RoomState};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tracing::{debug, warn};

use super::{Core, CoreFuture};
use crate::events::CoreEvent;
use crate::outgoing::Outgoing;
use crate::reply_relation::thread_root_of;
use crate::scheduled::{
    DELAYED_EVENTS_FEATURE, Delivery, Route, RouteChoice, RouteInput, RouteReason, ScheduledDraft,
    ScheduledMessage, ScheduledReply, ScheduledRow, ServerDelayed, StoredSchedule, check_send_at,
    choose_route, due_messages, max_delay_exceeded, max_delay_from_capabilities, message_content,
    next_due_in, parse_delayed_events, reconcile_with_server, rows_in_room, server_route_possible,
    settle_interrupted, was_sent_late,
};

/// How often the server's list is read.
const SERVER_SYNC: Duration = Duration::from_secs(60);
/// The longest single wait of the sender; timers drift while the computer
/// sleeps.
const MAX_WAIT: Duration = Duration::from_secs(30);
/// What a message scheduled on the server may be answered with before the
/// request counts as failed.
const SCHEDULE_TIMEOUT: Duration = Duration::from_secs(20);
/// What a second command on a message that is on its way out is told.
const BEING_SENT: &str = diddy_i18n::t_mark!("This message is being sent.");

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
    /// The user was told that due messages wait because the file cannot be
    /// written; once per failure, not on every attempt.
    told_save_failed: bool,
}

/// The scheduled messages of the signed-in account.
#[derive(Default)]
pub(super) struct ScheduledState {
    data: Mutex<Data>,
    /// Serialises disk loads and saves without holding `data` across awaits or
    /// blocking Tokio worker threads.
    io: tokio::sync::Mutex<()>,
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleOutcome {
    /// Names the message for [`Core::cancel_scheduled`].
    pub key: String,
    pub route: Route,
    pub reason: RouteReason,
}

fn now_ms() -> u64 {
    MilliSecondsSinceUnixEpoch::now().get().into()
}

fn new_id() -> String {
    use rand::RngExt as _;
    format!("{:x}-{:08x}", now_ms(), rand::rng().random::<u32>())
}

impl Core {
    fn scheduled_file(&self) -> std::path::PathBuf {
        self.inner.paths.data_dir().join("scheduled.json")
    }

    /// Reads the records of the signed-in account once. A file that cannot be
    /// read is left alone and fails the call; one that is not a schedule is
    /// kept under another name, so that the next save does not replace it.
    async fn load_scheduled(&self, client: &Client) -> Result<()> {
        let user_id = client.user_id().context("not logged in")?.to_string();
        self.load_scheduled_for(user_id).await
    }

    async fn load_scheduled_for(&self, user_id: String) -> Result<()> {
        const UNREADABLE: &str = diddy_i18n::t_mark!("The scheduled messages could not be read");
        if self.inner.scheduled.data().loaded_for.as_deref() == Some(user_id.as_str()) {
            return Ok(());
        }
        let _io = self.inner.scheduled.io.lock().await;
        if self.inner.scheduled.data().loaded_for.as_deref() == Some(user_id.as_str()) {
            return Ok(());
        }
        let path = self.scheduled_file();
        let user_for_read = user_id.clone();
        let (mut records, set_aside) = crate::tasks::task::spawn_blocking(move || {
            let mut set_aside = None;
            let records = match crate::private_file::read(&path) {
                Ok(bytes) => match StoredSchedule::decode(&bytes, &user_for_read) {
                    Ok(records) => records,
                    Err(err) => {
                        warn!("the scheduled messages file is damaged: {err}");
                        set_aside = Some(
                            crate::private_file::set_aside(&path)
                                .context(diddy_i18n::text(UNREADABLE))?,
                        );
                        Vec::new()
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(err) => return Err(err).context(diddy_i18n::text(UNREADABLE)),
            };
            Ok((records, set_aside))
        })
        .await
        .map_err(crate::tasks::error)
        .context("reading the scheduled messages was interrupted")??;
        settle_interrupted(&mut records);
        {
            let mut data = self.inner.scheduled.data();
            data.records = records;
            data.others.clear();
            data.loaded_for = Some(user_id);
        }
        if let Some(kept) = set_aside {
            self.notify_scheduled(
                String::new(),
                diddy_i18n::text(UNREADABLE).to_owned(),
                diddy_i18n::t!(
                    "Diddy starts with an empty list and kept the file as {{path}}.",
                    path = kept.display()
                ),
            );
        }
        Ok(())
    }

    fn notify_scheduled(&self, room_id: String, title: String, body: String) {
        self.emit(CoreEvent::Notification {
            room_id,
            event_id: String::new(),
            thread_root: None,
            sent_ts_ms: 0,
            title,
            body,
            is_highlight: false,
        });
    }

    /// Writes `records` for `user_id` on the blocking pool. Callers hold
    /// `self.inner.scheduled.io` so two writes cannot swap places.
    async fn write_scheduled_file(
        &self,
        user_id: &str,
        records: &[ScheduledMessage],
    ) -> Result<()> {
        let text = StoredSchedule::encode(user_id, records)?;
        let path = self.scheduled_file();
        crate::tasks::task::spawn_blocking(move || crate::private_file::write(&path, text))
            .await
            .map_err(crate::tasks::error)
            .context("saving the scheduled messages was interrupted")??;
        Ok(())
    }

    /// Changes the records, on disk first: when the file cannot be written,
    /// nothing changes in memory either and the caller reports a failure.
    async fn commit_scheduled(
        &self,
        change: impl FnOnce(&mut Vec<ScheduledMessage>),
    ) -> Result<()> {
        let _io = self.inner.scheduled.io.lock().await;
        let (user_id, candidate) = {
            let data = self.inner.scheduled.data();
            let user_id = data.loaded_for.clone().context("not logged in")?;
            let mut candidate = data.records.clone();
            change(&mut candidate);
            (user_id, candidate)
        };
        if let Err(err) = self.write_scheduled_file(&user_id, &candidate).await {
            warn!("saving the scheduled messages failed: {err:#}");
            return Err(err.context(diddy_i18n::t!(
                "The scheduled messages could not be saved, so nothing was changed"
            )));
        }
        let mut data = self.inner.scheduled.data();
        data.records = candidate;
        data.told_save_failed = false;
        Ok(())
    }

    /// Takes the record of this device with `key` out of the file and returns
    /// it, unless it is being sent. `None` when there is no such record.
    async fn take_local(&self, key: &str) -> Result<Option<ScheduledMessage>> {
        let _io = self.inner.scheduled.io.lock().await;
        let (user_id, record, candidate) = {
            let data = self.inner.scheduled.data();
            let Some(record) = local_record(&data.records, key) else {
                return Ok(None);
            };
            if record.delivery == Delivery::Sending {
                bail!(diddy_i18n::text(BEING_SENT));
            }
            let user_id = data.loaded_for.clone().context("not logged in")?;
            let mut candidate = data.records.clone();
            candidate.retain(|record| record.id != key);
            (user_id, record, candidate)
        };
        if let Err(err) = self.write_scheduled_file(&user_id, &candidate).await {
            warn!("saving the scheduled messages failed: {err:#}");
            return Err(err.context(diddy_i18n::t!(
                "The scheduled messages could not be saved, so nothing was changed"
            )));
        }
        let mut data = self.inner.scheduled.data();
        data.records = candidate;
        data.told_save_failed = false;
        Ok(Some(record))
    }

    /// Notes in the file that the record of this device with `key` is being
    /// handed to the send queue, and returns it. The record stays until
    /// [`Self::finish_sending`], so that a message is never only in memory on
    /// its way out. `None` when there is no such record.
    async fn start_sending(&self, key: &str) -> Result<Option<ScheduledMessage>> {
        let _io = self.inner.scheduled.io.lock().await;
        let (user_id, record, candidate) = {
            let data = self.inner.scheduled.data();
            let Some(record) = local_record(&data.records, key) else {
                return Ok(None);
            };
            if record.delivery == Delivery::Sending {
                bail!(diddy_i18n::text(BEING_SENT));
            }
            let user_id = data.loaded_for.clone().context("not logged in")?;
            let mut candidate = data.records.clone();
            set_delivery(&mut candidate, key, Delivery::Sending);
            (user_id, record, candidate)
        };
        if let Err(err) = self.write_scheduled_file(&user_id, &candidate).await {
            warn!("saving the scheduled messages failed: {err:#}");
            return Err(err.context(diddy_i18n::t!(
                "The scheduled messages could not be saved, so nothing was changed"
            )));
        }
        let mut data = self.inner.scheduled.data();
        data.records = candidate;
        data.told_save_failed = false;
        Ok(Some(record))
    }

    /// Like [`Self::start_sending`], for a message whose time has come:
    /// `Ok(None)` when it was cancelled or taken in hand meanwhile, and `Err`
    /// when the file cannot be written, which leaves it waiting.
    async fn start_due(&self, due: &ScheduledMessage) -> Result<Option<ScheduledMessage>, ()> {
        let waits = local_record(&self.inner.scheduled.data().records, &due.id)
            .is_some_and(|record| record.delivery == Delivery::Waiting);
        if !waits {
            return Ok(None);
        }
        match self.start_sending(&due.id).await {
            Ok(record) => Ok(record),
            Err(err) => {
                let tell =
                    !std::mem::replace(&mut self.inner.scheduled.data().told_save_failed, true);
                if tell {
                    self.notify_scheduled(
                        due.room_id.clone(),
                        diddy_i18n::t!("Scheduled message not sent yet").to_owned(),
                        diddy_i18n::t!(
                            "Diddy will try again. {{error}}",
                            error = format!("{err:#}")
                        ),
                    );
                }
                Err(())
            }
        }
    }

    /// Records what came of handing over `key`: sent, it is forgotten; refused,
    /// it is kept with the reason. Applied even when it cannot be written: the
    /// file then still says "being sent", which the next start reads as
    /// interrupted.
    async fn finish_sending(&self, key: &str, result: &Result<()>) {
        let change = |records: &mut Vec<ScheduledMessage>| match result {
            Ok(()) => records.retain(|record| record.id != key),
            Err(err) => set_delivery(
                records,
                key,
                Delivery::Failed {
                    reason: crate::no_answer::text(err),
                },
            ),
        };
        if self.commit_scheduled(change).await.is_err() {
            let mut data = self.inner.scheduled.data();
            change(&mut data.records);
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
    pub fn schedule_message(&self, mut request: ScheduleRequest) -> CoreFuture<ScheduleOutcome> {
        let core = self.clone();
        self.run(async move {
            let now = now_ms();
            if let Some(problem) = check_send_at(request.send_at_ms, now).message() {
                bail!("{problem}");
            }
            let client = core.client().await?;
            core.load_scheduled(&client).await?;
            let room_id = RoomId::parse(&request.room_id)?;
            let room = client.get_room(&room_id).context("unknown room")?;
            if let Some(reply) = &mut request.reply
                && let Ok(answered) = EventId::parse(&reply.event_id)
            {
                let thread_root = thread_root_of(&room, &answered).await?;
                reply.thread_root = thread_root.map(|root| root.to_string());
            }
            if room.state() != RoomState::Joined {
                bail!(diddy_i18n::t!("You are not in this room."));
            }
            let mut message = request.message.clone();
            core.link_rooms(&mut message.mentions).await;
            let content = message_content(message, request.reply.as_ref())?;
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
                match schedule_on_server(&room, &content, request.send_at_ms, SCHEDULE_TIMEOUT)
                    .await
                {
                    Ok(id) => delay_id = Some(id),
                    Err(Some(err)) => {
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
                    Err(None) => {
                        route = Route::Local;
                        reason = RouteReason::ServerFailed;
                        warn!("scheduling on the server timed out");
                    }
                }
            }
            let key = new_id();
            let record = ScheduledMessage {
                id: key.clone(),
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
                delivery: Delivery::Waiting,
            };
            let saved = core
                .commit_scheduled(|records| records.push(record.clone()))
                .await;
            if let Err(err) = saved {
                // Nothing was scheduled on this device. A message the server
                // already holds is taken back, so that the failure is true.
                let Some(delay_id) = record.delay_id.clone() else {
                    return Err(err);
                };
                match client
                    .update_delayed_event(delay_id, UpdateAction::Cancel, None)
                    .await
                {
                    Ok(_) => return Err(err),
                    // The server will send it: that is scheduled, and it is
                    // listed so that it can still be cancelled.
                    Err(cancel) => {
                        warn!("taking back the delayed event failed: {cancel:#}");
                        core.inner.scheduled.data().records.push(record);
                    }
                }
            }
            core.inner.scheduled.wake.notify_one();
            Ok(ScheduleOutcome { key, route, reason })
        })
    }

    /// The scheduled messages of a room, the earliest first: those of this
    /// device and what other devices left on the server. Answers from what is
    /// known; the server's list is read in the background.
    pub fn scheduled_messages(&self, room_id: String) -> CoreFuture<Vec<ScheduledRow>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.load_scheduled(&client).await?;
            let mut rows = {
                let data = core.inner.scheduled.data();
                rows_in_room(&data.records, &data.others, &room_id)
            };
            for row in rows.iter_mut().filter(|row| row.room_id != room_id) {
                row.room_name = Some(room_label(&client, &row.room_id));
            }
            Ok(rows)
        })
    }

    /// Cancels a scheduled message.
    pub fn cancel_scheduled(&self, key: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.load_scheduled(&client).await?;
            core.finish_scheduled(&client, &key, UpdateAction::Cancel)
                .await
        })
    }

    /// Sends a scheduled message right away.
    pub fn send_scheduled_now(&self, key: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.load_scheduled(&client).await?;
            match core.start_sending(&key).await? {
                Some(local) => {
                    let result = core.send_local(&client, &local).await;
                    core.finish_sending(&local.id, &result).await;
                    result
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
            core.load_scheduled(&client).await?;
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
                    (None, None) => {
                        bail!(diddy_i18n::t!("This scheduled message is already gone."))
                    }
                }
            };
            core.finish_scheduled(&client, &key, UpdateAction::Cancel)
                .await?;
            Ok(draft)
        })
    }

    /// Cancels or sends a message that waits on the server, or cancels one
    /// that waits on this device, and forgets it. A message the server no
    /// longer has was already sent or cancelled. A message of this device is
    /// only cancelled when the file no longer holds it.
    async fn finish_scheduled(
        &self,
        client: &Client,
        key: &str,
        action: UpdateAction,
    ) -> Result<()> {
        if self.take_local(key).await?.is_some() {
            return Ok(());
        }
        let delay_id = {
            let data = self.inner.scheduled.data();
            match data.records.iter().find(|record| record.id == key) {
                Some(record) => record.delay_id.clone().context("no delay id")?,
                None => data
                    .others
                    .iter()
                    .find(|event| event.delay_id == key)
                    .map(|event| event.delay_id.clone())
                    .context(diddy_i18n::t!("This scheduled message is already gone."))?,
            }
        };
        if let Err(err) = client
            .update_delayed_event(delay_id.clone(), action, None)
            .await
        {
            warn!("updating the delayed event failed: {err:#}");
            // The server forgets a message once it is sent or cancelled;
            // then it is gone for good, and what is on screen is stale.
            if self.server_lost(client, &delay_id).await {
                self.forget(key).await;
                bail!(diddy_i18n::t!(
                    "The server already sent or cancelled this message."
                ));
            }
            return Err(anyhow!(diddy_i18n::t!(
                "The server did not accept that: {{error}}",
                error = err
            )));
        }
        self.forget(key).await;
        Ok(())
    }

    /// Whether the server answered with a list that has no `delay_id`.
    async fn server_lost(&self, client: &Client, delay_id: &str) -> bool {
        match self.read_server_list(client).await {
            Ok(list) => !list.iter().any(|event| event.delay_id == delay_id),
            Err(_) => false,
        }
    }

    /// Forgets a message the server sent, cancelled or lost. The server
    /// decides about these: a failed write is only logged, as the next
    /// comparison with its list drops a record it no longer has.
    async fn forget(&self, key: &str) {
        let _io = self.inner.scheduled.io.lock().await;
        let snapshot = {
            let mut data = self.inner.scheduled.data();
            data.records.retain(|record| record.id != key);
            data.others.retain(|event| event.delay_id != key);
            data.loaded_for
                .clone()
                .map(|user_id| (user_id, data.records.clone()))
        };
        if let Some((user_id, records)) = snapshot
            && let Err(err) = self.write_scheduled_file(&user_id, &records).await
        {
            warn!("saving the scheduled messages failed: {err:#}");
        }
    }

    async fn read_server_list(&self, client: &Client) -> Result<Vec<ServerDelayed>> {
        let response = client
            .send(get_all_delayed_events::msc4140::Request::new())
            .await
            .map_err(crate::tasks::error)?;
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
        let _io = self.inner.scheduled.io.lock().await;
        let to_save = {
            let mut data = self.inner.scheduled.data();
            let result =
                reconcile_with_server(std::mem::take(&mut data.records), &list, requested_at);
            let changed = !result.gone.is_empty();
            data.records = result.keep;
            data.others = result.others;
            changed
                .then(|| {
                    data.loaded_for
                        .clone()
                        .map(|user_id| (user_id, data.records.clone()))
                })
                .flatten()
        };
        if let Some((user_id, records)) = to_save
            && let Err(err) = self.write_scheduled_file(&user_id, &records).await
        {
            warn!("saving the scheduled messages failed: {err:#}");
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
            bail!(diddy_i18n::t!("You are no longer in this room."));
        }
        let content: RoomMessageEventContent = serde_json::from_value(record.content.clone())?;
        self.send_content(&room_id, content).await
    }

    /// Sends the messages of this device that are due. `Err` when they are
    /// held back because the file cannot be written.
    async fn send_due_scheduled(&self, client: &Client) -> Result<(), ()> {
        let now = now_ms();
        // The rooms come from the store at start; before that, wait.
        let synced = !client.joined_rooms().is_empty();
        let due: Vec<ScheduledMessage> = due_messages(&self.inner.scheduled.data().records, now)
            .into_iter()
            .filter(|record| {
                synced
                    || RoomId::parse(&record.room_id)
                        .ok()
                        .and_then(|id| client.get_room(&id))
                        .is_some()
            })
            .cloned()
            .collect();
        if due.is_empty() {
            return Ok(());
        }
        for record in due {
            let Some(record) = self.start_due(&record).await? else {
                continue;
            };
            let room_name = room_label(client, &record.room_id);
            let result = self.send_local(client, &record).await;
            self.finish_sending(&record.id, &result).await;
            match result {
                Ok(()) if was_sent_late(record.send_at_ms, now) => {
                    self.notify_scheduled(
                        record.room_id.clone(),
                        diddy_i18n::t!("Scheduled message sent late").to_owned(),
                        diddy_i18n::t!(
                            "{{room}}: it was due earlier, but Diddy was not running.",
                            room = room_name
                        ),
                    );
                }
                Ok(()) => {}
                Err(err) => {
                    warn!("sending a scheduled message failed: {err:#}");
                    self.notify_scheduled(
                        record.room_id.clone(),
                        diddy_i18n::t!("Scheduled message not sent").to_owned(),
                        format!("{room_name}: {err}"),
                    );
                }
            }
        }
        Ok(())
    }

    /// Runs for the signed-in account: sends the local messages when they are
    /// due (on start the overdue ones) and keeps the list in line with the
    /// server's.
    pub(super) async fn watch_scheduled(self, client: Client) {
        let mut next_server_sync = crate::tasks::time::Instant::now();
        loop {
            // A no-op once the file was read.
            if let Err(err) = self.load_scheduled(&client).await {
                warn!("{err:#}");
                crate::tasks::time::sleep(MAX_WAIT).await;
                continue;
            }
            let held_back = self.send_due_scheduled(&client).await.is_err();
            if crate::tasks::time::Instant::now() >= next_server_sync {
                self.sync_scheduled_with_server(&client).await;
                next_server_sync = crate::tasks::time::Instant::now() + SERVER_SYNC;
            }
            let wait = {
                let data = self.inner.scheduled.data();
                next_due_in(&data.records, now_ms())
                    // What could not be written is not retried at once.
                    .filter(|_| !held_back)
                    .map_or(MAX_WAIT, |ms| Duration::from_millis(ms.saturating_add(50)))
            }
            .min(MAX_WAIT)
            .min(next_server_sync.saturating_duration_since(crate::tasks::time::Instant::now()))
            // Never spin: a message due now has just been sent or is waiting
            // for the first sync.
            .max(Duration::from_millis(250));
            tokio::select! {
                () = crate::tasks::time::sleep(wait) => {}
                () = self.inner.scheduled.wake.notified() => {}
            }
        }
    }
}

fn local_record(records: &[ScheduledMessage], key: &str) -> Option<ScheduledMessage> {
    records
        .iter()
        .find(|record| record.id == key && record.route == Route::Local)
        .cloned()
}

fn set_delivery(records: &mut [ScheduledMessage], key: &str, delivery: Delivery) {
    if let Some(record) = records.iter_mut().find(|record| record.id == key) {
        record.delivery = delivery;
    }
}

fn room_label(client: &Client, room_id: &str) -> String {
    RoomId::parse(room_id)
        .ok()
        .and_then(|id| client.get_room(&id))
        .map_or_else(
            || "a room".to_owned(),
            |room| {
                room.cached_display_name()
                    .map_or_else(|| room.room_id().to_string(), |name| name.to_string())
            },
        )
}

/// Leaves a message on the server until `send_at_ms` and returns its delay ID;
/// the error is `None` when the server did not answer in time.
///
/// Without an answer the server may have the message all the same, and then
/// both it and this device would send it. So the request is made once more with
/// the same transaction ID: a server that has the message only repeats its
/// answer.
async fn schedule_on_server(
    room: &Room,
    content: &Value,
    send_at_ms: u64,
    timeout: Duration,
) -> std::result::Result<String, Option<matrix_sdk::Error>> {
    let transaction = TransactionId::new();
    let mut failure = None;
    for _ in 0..2 {
        let delay = Duration::from_millis(send_at_ms.saturating_sub(now_ms()));
        let request = room
            .send_raw("m.room.message", content.clone())
            .into_delayed(delay)
            .with_transaction_id(&transaction);
        failure = match crate::tasks::time::timeout(timeout, request).await {
            Ok(Ok(response)) => return Ok(response.delay_id),
            // A refusal: the server does not have it.
            Ok(Err(err)) if error_body(&err).is_some() => return Err(Some(err)),
            Ok(Err(err)) => Some(err),
            Err(_) => None,
        };
    }
    Err(failure)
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
    use matrix_sdk::ruma::room_id;
    use matrix_sdk::test_utils::mocks::MatrixMockServer;

    use super::*;

    /// The server may have the message although its answer got lost. Diddy
    /// kept the message to send it from this device, so it was sent twice.
    #[tokio::test]
    async fn a_lost_answer_is_asked_for_again_under_the_same_id() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        server.mock_room_state_encryption().plain().mount().await;
        // The mock server does not know the endpoint and answers with an empty
        // error, like a proxy in front of a homeserver that took too long.
        let content = json!({ "msgtype": "m.text", "body": "hi" });
        let send_at = now_ms() + 3_600_000;
        let limit = Duration::from_secs(10);
        let failed = schedule_on_server(&room, &content, send_at, limit).await;
        assert!(failed.is_err_and(|err| err.is_some()));
        let requests = server.server().received_requests().await.unwrap();
        let sends: Vec<&str> = requests
            .iter()
            .map(|request| request.url.path())
            .filter(|path| path.contains("/delayed_event/"))
            .collect();
        assert_eq!(sends.len(), 2);
        assert_eq!(sends[0], sends[1], "the transaction ID stays the same");
    }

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

    const ME: &str = "@me:x";

    fn local(id: &str) -> ScheduledMessage {
        ScheduledMessage {
            id: id.into(),
            room_id: "!r:x".into(),
            send_at_ms: 2000,
            created_at_ms: 1000,
            route: Route::Local,
            delay_id: None,
            encrypted_ahead: false,
            content: json!({"msgtype": "m.text", "body": id}),
            draft: ScheduledDraft::default(),
            reason: None,
            delivery: Delivery::Waiting,
        }
    }

    fn run<T>(core: &Core, future: impl std::future::Future<Output = T>) -> T {
        core.runtime_handle().block_on(future)
    }

    fn core_in(dir: &std::path::Path) -> (Core, async_channel::Receiver<CoreEvent>) {
        let (core, events) = Core::new(crate::AppPaths::in_dir(dir)).unwrap();
        run(&core, core.load_scheduled_for(ME.to_owned())).unwrap();
        (core, events)
    }

    fn ids(core: &Core) -> Vec<String> {
        let data = core.inner.scheduled.data();
        data.records
            .iter()
            .map(|record| record.id.clone())
            .collect()
    }

    /// The ids a restart would find.
    fn stored_ids(core: &Core) -> Vec<String> {
        let bytes = std::fs::read(core.scheduled_file()).unwrap();
        let records = StoredSchedule::decode(&bytes, ME).unwrap();
        records.into_iter().map(|record| record.id).collect()
    }

    /// A directory where the file belongs makes every write fail.
    fn block_writes(core: &Core) -> impl FnOnce() + '_ {
        let path = core.scheduled_file();
        let aside = path.with_extension("aside");
        std::fs::rename(&path, &aside).unwrap();
        std::fs::create_dir_all(path.join("blocker")).unwrap();
        move || {
            std::fs::remove_dir_all(&path).unwrap();
            std::fs::rename(&aside, &path).unwrap();
        }
    }

    fn add(core: &Core, id: &str) -> Result<()> {
        run(
            core,
            core.commit_scheduled(|records| records.push(local(id))),
        )
    }

    #[test]
    fn a_cancel_that_cannot_be_saved_leaves_the_message_scheduled() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = core_in(dir.path());
        add(&core, "a").unwrap();

        let unblock = block_writes(&core);
        assert!(run(&core, core.take_local("a")).is_err());
        assert_eq!(ids(&core), ["a"]);
        unblock();
        assert_eq!(stored_ids(&core), ["a"]);

        // The retry succeeds, and a restart does not find the message again.
        assert_eq!(run(&core, core.take_local("a")).unwrap().unwrap().id, "a");
        assert_eq!(ids(&core), [] as [&str; 0]);
        assert_eq!(stored_ids(&core), [] as [&str; 0]);
    }

    #[test]
    fn scheduling_that_cannot_be_saved_fails_and_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = core_in(dir.path());
        add(&core, "a").unwrap();

        let unblock = block_writes(&core);
        assert!(add(&core, "b").is_err());
        assert_eq!(ids(&core), ["a"]);
        unblock();

        add(&core, "b").unwrap();
        let (restarted, _events) = core_in(dir.path());
        assert_eq!(ids(&restarted), ["a", "b"]);
    }

    fn delivery(core: &Core, id: &str) -> Delivery {
        let data = core.inner.scheduled.data();
        local_record(&data.records, id).unwrap().delivery
    }

    fn refused() -> Result<()> {
        Err(anyhow!("You are no longer in this room."))
    }

    #[test]
    fn of_a_batch_only_the_failed_message_needs_attention() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = core_in(dir.path());
        add(&core, "a").unwrap();
        add(&core, "b").unwrap();

        let first = run(&core, core.start_due(&local("a"))).unwrap().unwrap();
        run(&core, core.finish_sending(&first.id, &Ok(())));
        let second = run(&core, core.start_due(&local("b"))).unwrap().unwrap();
        run(&core, core.finish_sending(&second.id, &refused()));

        let (restarted, _events) = core_in(dir.path());
        assert_eq!(ids(&restarted), ["b"]);
        assert_eq!(
            delivery(&restarted, "b"),
            Delivery::Failed {
                reason: "You are no longer in this room.".into()
            }
        );
        // It is not sent again on its own, but the user can.
        assert_eq!(run(&restarted, restarted.start_due(&local("b"))), Ok(None));
        assert!(
            run(&restarted, restarted.start_sending("b"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_message_stays_in_the_file_until_the_send_queue_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = core_in(dir.path());
        add(&core, "a").unwrap();
        run(&core, core.start_sending("a")).unwrap().unwrap();

        assert_eq!(stored_ids(&core), ["a"]);
        // Neither a second send nor a cancel gets hold of it meanwhile.
        assert!(run(&core, core.start_sending("a")).is_err());
        assert!(run(&core, core.take_local("a")).is_err());
        assert_eq!(run(&core, core.start_due(&local("a"))), Ok(None));
        // Diddy stops here: the next start asks instead of sending again.
        let (restarted, _events) = core_in(dir.path());
        assert!(matches!(
            delivery(&restarted, "a"),
            Delivery::Failed { reason } if reason == crate::scheduled::INTERRUPTED
        ));
    }

    #[test]
    fn due_messages_wait_while_the_file_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core_in(dir.path());
        add(&core, "a").unwrap();

        let unblock = block_writes(&core);
        assert_eq!(run(&core, core.start_due(&local("a"))), Err(()));
        assert_eq!(run(&core, core.start_due(&local("a"))), Err(()));
        assert_eq!(delivery(&core, "a"), Delivery::Waiting);
        // The user is told once, not on every attempt.
        assert!(matches!(
            events.try_recv(),
            Ok(CoreEvent::Notification { .. })
        ));
        assert!(events.try_recv().is_err());
        unblock();

        assert!(run(&core, core.start_due(&local("a"))).unwrap().is_some());
    }

    #[test]
    fn the_outcome_of_a_send_counts_even_without_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = core_in(dir.path());
        add(&core, "a").unwrap();
        add(&core, "b").unwrap();
        run(&core, core.start_sending("a")).unwrap();
        run(&core, core.start_sending("b")).unwrap();

        let unblock = block_writes(&core);
        run(&core, core.finish_sending("a", &Ok(())));
        run(&core, core.finish_sending("b", &refused()));
        assert_eq!(ids(&core), ["b"]);
        assert!(matches!(delivery(&core, "b"), Delivery::Failed { .. }));
        unblock();
    }

    #[test]
    fn a_damaged_file_is_kept_before_it_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = Core::new(crate::AppPaths::in_dir(dir.path())).unwrap();
        let path = core.scheduled_file();
        crate::private_file::write(&path, "{ broken").unwrap();

        run(&core, core.load_scheduled_for(ME.to_owned())).unwrap();
        add(&core, "a").unwrap();

        let mut kept = path.clone().into_os_string();
        kept.push(".unreadable");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "{ broken");
        assert_eq!(stored_ids(&core), ["a"]);
        assert!(matches!(
            events.try_recv(),
            Ok(CoreEvent::Notification { .. })
        ));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = Core::new(crate::AppPaths::in_dir(dir.path())).unwrap();
        std::fs::create_dir_all(core.scheduled_file()).unwrap();

        assert!(run(&core, core.load_scheduled_for(ME.to_owned())).is_err());
        assert!(add(&core, "a").is_err());
        assert!(core.scheduled_file().is_dir());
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
