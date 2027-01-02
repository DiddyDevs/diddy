//! Runs the requests of `diddy-rtc` over the Matrix SDK and tells it what happens in a room.
//! What to ask for and what the answers mean is decided there, not here.

mod http;
mod keys;
mod listen;
mod rules;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use diddy_rtc::port::{Failure, Origin, Outgoing, Place, Reply, Request, RoomEvent};
use matrix_sdk::config::RequestConfig;
use matrix_sdk::executor::{AbortOnDrop, JoinHandleExt as _, spawn};
use matrix_sdk::room::{IncludeRelations, RelationsOptions};
use matrix_sdk::ruma::api::client::delayed_events::{
    DelayParameters, delayed_state_event,
    update_delayed_event::{self, UpdateAction},
};
use matrix_sdk::ruma::api::client::discovery::get_capabilities;
use matrix_sdk::ruma::api::client::redact::redact_event;
use matrix_sdk::ruma::events::relation::RelationType;
use matrix_sdk::ruma::events::{StateEventType, TimelineEventType};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{OwnedEventId, TransactionId, UInt};
use matrix_sdk::{HttpError, Room};
use serde_json::Value;
use web_time::SystemTime;

pub use self::listen::Listener;
pub use self::listen::{snapshot, watch};
use self::rules::{DelayLimit, Refusal, check_delay, delay_limit, failure, room_event};

/// Which devices media keys are exchanged with, chosen per call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyTrust {
    /// Every device that can be attributed, except unsigned ones and changed identities of users
    /// we verified.
    AllDevices,
    /// Cross-signed devices only, and nobody while ours is not cross-signed (MSC4153).
    VerifiedOnly,
}

/// The requests of one call.
#[derive(Clone)]
pub struct Matrix {
    room: Room,
    trust: KeyTrust,
    learned: Arc<Learned>,
}

/// What the homeserver has shown of itself.
#[derive(Default)]
struct Learned {
    /// It only takes delayed events as they were asked for before MSC4140 had its own endpoints.
    old_delays: AtomicBool,
    /// The media servers, asked for ahead of the call's first question and only good for that
    /// one: nothing is cached.
    early_transports: Mutex<Option<AbortOnDrop<Result<Reply, Failure>>>>,
}

/// A restart that hangs is worth less than the next one.
const RESTART_WITHIN: Duration = Duration::from_secs(5);
const REQUEST_WITHIN: Duration = Duration::from_secs(15);
const TOKEN_WITHIN: Duration = Duration::from_secs(20);
/// Pages of 100 raised hands that are read.
const HAND_PAGES: usize = 3;

/// A few retries, which all requests but restarts get.
fn patient() -> RequestConfig {
    RequestConfig::short_retry()
        .timeout(REQUEST_WITHIN)
        .max_retry_time(REQUEST_WITHIN * 2)
}

fn once(within: Duration) -> RequestConfig {
    RequestConfig::new().disable_retry().timeout(within)
}

impl Matrix {
    /// Sends nothing.
    pub fn new(room: Room, trust: KeyTrust) -> Self {
        Self {
            room,
            trust,
            learned: Arc::default(),
        }
    }

    /// The room as it stands, and what happens there and to its keys from now on, for as long as
    /// the result is held. Call it before our membership goes out: nothing is replayed.
    /// `with_slots` asks the server for the slots, which calls in the current format have.
    pub async fn listen(
        &self,
        with_slots: bool,
    ) -> anyhow::Result<(Listener, diddy_rtc::port::CallRoom)> {
        // Asking for the slots takes a round trip, which the list of media servers can share.
        // The call asks for it as soon as it has the room.
        if with_slots {
            let client = self.room.client();
            let asked = spawn(async move { http::transports(&client).await });
            *self.early_transports() = Some(asked.abort_on_drop());
        }
        listen::listen(self.room.clone(), self.trust, with_slots).await
    }

    fn early_transports(&self) -> MutexGuard<'_, Option<AbortOnDrop<Result<Reply, Failure>>>> {
        let early = &self.learned.early_transports;
        early.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The first question gets what [`Matrix::listen`] asked ahead, a failure too. Every later
    /// one asks anew.
    async fn transports(&self) -> Result<Reply, Failure> {
        let early = self.early_transports().take();
        if let Some(early) = early
            && let Ok(answer) = early.await
        {
            return answer;
        }
        http::transports(&self.room.client()).await
    }

    /// Does what `request` asks.
    pub async fn run(&self, request: Request) -> Result<Reply, Failure> {
        match request {
            Request::Send(event) => self.send(event).await,
            Request::Schedule { event, after } => self.schedule(event, after).await,
            Request::Restart { delay_id } => {
                self.update(delay_id, UpdateAction::Restart, once(RESTART_WITHIN))
                    .await
            }
            Request::SendNow { delay_id } => {
                self.update(delay_id, UpdateAction::Send, patient()).await
            }
            Request::Cancel { delay_id } => {
                self.update(delay_id, UpdateAction::Cancel, patient()).await
            }
            Request::Redact { event_id } => self.redact(&event_id).await,
            Request::SendKey {
                event_type,
                content,
                to,
            } => keys::send(&self.room.client(), self.trust, event_type, content.0, to).await,
            Request::Token(request) => http::token(&self.room, request).await,
            Request::Transports => self.transports().await,
            Request::Hands { event_id } => self.hands(&event_id).await,
        }
    }

    async fn send(&self, event: Outgoing) -> Result<Reply, Failure> {
        let Outgoing {
            event_type,
            place,
            content,
        } = event;
        let event_id = match place {
            Place::State { state_key } => self
                .room
                .send_state_event_raw(&event_type, &state_key, content)
                .with_request_config(patient())
                .await
                .map_err(|error| sdk_failure(&error, false))?
                .event_id
                .to_string(),
            Place::Sticky { lasts } => {
                let sticky = self
                    .room
                    .client()
                    .supports_sticky_events()
                    .await
                    .map_err(|error| http_failure(&error, false))?;
                let send = self
                    .room
                    .send_raw(&event_type, content)
                    .with_request_config(patient());
                let send = if sticky {
                    send.with_sticky_duration(lasts)
                } else {
                    send
                };
                let sent = send.await.map_err(|error| sdk_failure(&error, false))?;
                sent.response.event_id.to_string()
            }
            Place::Message => self
                .room
                .send_raw(&event_type, content)
                .with_request_config(patient())
                .await
                .map_err(|error| sdk_failure(&error, false))?
                .response
                .event_id
                .to_string(),
        };
        Ok(Reply::Sent { event_id })
    }

    async fn schedule(&self, event: Outgoing, after: Duration) -> Result<Reply, Failure> {
        match self.try_schedule(event, after).await {
            // Why it said no may be in its capabilities. They are asked for only now, so that a
            // join does not wait for them.
            Err(
                failed @ (Failure::TooLong { .. }
                | Failure::Forbidden(_)
                | Failure::Refused(_)
                | Failure::Unsupported),
            ) => check_delay(self.delay_limit().await, after).and(Err(failed)),
            other => other,
        }
    }

    async fn try_schedule(&self, event: Outgoing, after: Duration) -> Result<Reply, Failure> {
        let Outgoing {
            event_type,
            place,
            content,
        } = event;
        if !self.learned.old_delays.load(Ordering::Relaxed) {
            let scheduled = match &place {
                Place::State { state_key } => self
                    .room
                    .send_state_event_raw(&event_type, state_key, content.clone())
                    .with_request_config(patient())
                    .into_delayed(after)
                    .await
                    .map(|response| response.delay_id),
                Place::Sticky { lasts } => self
                    .room
                    .send_raw(&event_type, content.clone())
                    .with_sticky_duration(*lasts)
                    .with_request_config(patient())
                    .into_delayed(after)
                    .await
                    .map(|response| response.delay_id),
                Place::Message => self
                    .room
                    .send_raw(&event_type, content.clone())
                    .with_request_config(patient())
                    .into_delayed(after)
                    .await
                    .map(|response| response.delay_id),
            };
            match scheduled {
                Ok(delay_id) => return Ok(Reply::Scheduled { delay_id }),
                Err(error) => {
                    let failed = sdk_failure(&error, false);
                    if failed != Failure::Unsupported {
                        return Err(failed);
                    }
                }
            }
        }
        // The old way has no place for stickiness, and the SDK does not encrypt for it.
        let Place::State { state_key } = place else {
            return Err(Failure::Unsupported);
        };
        let body = Raw::new(&content)
            .map_err(|error| Failure::Refused(error.to_string()))?
            .cast_unchecked();
        let request = delayed_state_event::msc4140::Request::new_raw(
            self.room.room_id().to_owned(),
            state_key,
            StateEventType::from(event_type.as_str()),
            DelayParameters::Timeout { timeout: after },
            body,
        );
        let response = self
            .room
            .client()
            .send(request)
            .with_request_config(patient())
            .await
            .map_err(|error| http_failure(&error, false))?;
        self.learned.old_delays.store(true, Ordering::Relaxed);
        Ok(Reply::Scheduled {
            delay_id: response.delay_id,
        })
    }

    /// A server that does not answer is not held to anything.
    async fn delay_limit(&self) -> DelayLimit {
        let answer = self
            .room
            .client()
            .send(get_capabilities::v3::Request::new())
            .with_request_config(once(RESTART_WITHIN))
            .await;
        let Ok(answer) = answer else {
            return DelayLimit::Most(None);
        };
        let capability = ["m.delayed_events", "org.matrix.msc4140.delayed_events"]
            .iter()
            .find_map(|name| answer.capabilities.get(name));
        delay_limit(capability.as_deref())
    }

    async fn update(
        &self,
        delay_id: String,
        action: UpdateAction,
        config: RequestConfig,
    ) -> Result<Reply, Failure> {
        let client = self.room.client();
        if !self.learned.old_delays.load(Ordering::Relaxed) {
            match client
                .update_delayed_event(delay_id.clone(), action.clone(), Some(config))
                .await
            {
                Ok(_) => return Ok(Reply::Done),
                Err(error) => {
                    let failed = sdk_failure(&error, true);
                    if failed != Failure::Unsupported {
                        return Err(failed);
                    }
                }
            }
        }
        let request = update_delayed_event::msc4140_v1::Request::new(delay_id, action);
        client
            .send(request)
            .with_request_config(config.force_auth())
            .await
            .map_err(|error| http_failure(&error, true))?;
        self.learned.old_delays.store(true, Ordering::Relaxed);
        Ok(Reply::Done)
    }

    async fn redact(&self, event_id: &str) -> Result<Reply, Failure> {
        let event_id = parse_event_id(event_id)?;
        let request = redact_event::v3::Request::new(
            self.room.room_id().to_owned(),
            event_id,
            TransactionId::new(),
        );
        self.room
            .client()
            .send(request)
            .with_request_config(patient())
            .await
            .map_err(|error| http_failure(&error, false))?;
        Ok(Reply::Done)
    }

    async fn hands(&self, event_id: &str) -> Result<Reply, Failure> {
        let event_id = parse_event_id(event_id)?;
        let mut events: Vec<RoomEvent> = Vec::new();
        let mut from = None;
        for _ in 0..HAND_PAGES {
            let options = RelationsOptions {
                from: from.take(),
                limit: Some(UInt::from(100_u32)),
                include_relations: IncludeRelations::RelationsOfTypeAndEventType(
                    RelationType::Annotation,
                    TimelineEventType::Reaction,
                ),
                ..RelationsOptions::default()
            };
            let page = self
                .room
                .relations(event_id.clone(), options)
                .await
                .map_err(|error| sdk_failure(&error, false))?;
            events.extend(page.chunk.iter().filter_map(|event| {
                let origin = origin(event.encryption_info().map(|info| &**info));
                room_event(&json_of(event.raw())?, origin)
            }));
            from = page.next_batch_token;
            if from.is_none() {
                break;
            }
        }
        Ok(Reply::Events(events))
    }
}

fn parse_event_id(event_id: &str) -> Result<OwnedEventId, Failure> {
    OwnedEventId::try_from(event_id).map_err(|error| Failure::Refused(error.to_string()))
}

fn json_of<T>(raw: &Raw<T>) -> Option<Value> {
    serde_json::from_str(raw.json().get()).ok()
}

fn origin(info: Option<&matrix_sdk::deserialized_responses::EncryptionInfo>) -> Origin {
    match info {
        None => Origin::Cleartext,
        Some(info) => Origin::Encrypted {
            device_id: info.sender_device.as_ref().map(ToString::to_string),
        },
    }
}

fn server_refusal(error: &matrix_sdk::ruma::api::error::Error) -> Refusal {
    use matrix_sdk::ruma::api::error::{ErrorBody, ErrorKind, RetryAfter};

    let mut refusal = Refusal {
        status: error.status_code.as_u16(),
        ..Refusal::default()
    };
    let ErrorBody::Standard(body) = &error.body else {
        return refusal;
    };
    refusal.errcode = body.kind.errcode().to_string();
    refusal.message = body.message.clone();
    if let ErrorKind::LimitExceeded(limit) = &body.kind {
        refusal.retry_after = match limit.retry_after {
            Some(RetryAfter::Delay(delay)) => Some(delay),
            Some(RetryAfter::DateTime(time)) => time.duration_since(SystemTime::now()).ok(),
            None => None,
        };
    }
    refusal.most = body.kind.custom_json_data().and_then(|data| {
        ["max_delay_ms", "org.matrix.msc4140.max_delay", "max_delay"]
            .iter()
            .find_map(|name| data.get(*name)?.as_u64())
            .map(Duration::from_millis)
    });
    refusal
}

fn http_failure(error: &HttpError, delayed: bool) -> Failure {
    match error.as_client_api_error() {
        Some(answer) => failure(server_refusal(answer), delayed),
        None if matches!(error, HttpError::IntoHttp(_)) => Failure::Refused(error.to_string()),
        None => Failure::Unreachable(error.to_string()),
    }
}

fn sdk_failure(error: &matrix_sdk::Error, delayed: bool) -> Failure {
    match error {
        matrix_sdk::Error::Http(error) => http_failure(error, delayed),
        // Ours: encryption, the store, a room we are not in.
        other => Failure::Refused(other.to_string()),
    }
}

#[cfg(test)]
mod tests;
