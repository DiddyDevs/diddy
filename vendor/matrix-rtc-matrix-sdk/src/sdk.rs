// Copyright 2026 Element Creations Ltd.
//
// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Element-Commercial
// Please see LICENSE in the repository root for full details.

//! The `matrix_sdk::Client` implementation of [`MatrixBackend`]: sends as
//! Client-Server requests, room subjects re-read from the SDK on every sync
//! that touches the room, to-device and timeline events from event handlers.
//! Dialects and MatrixRTC parsing are not here: the wrapper and the feeder do
//! those for every backend. Requires the `matrix-sdk` feature.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, PoisonError, RwLock};
use web_time::{Duration, Instant};

use async_trait::async_trait;
use matrix_rtc_core::{
    BackendError, CommandError, EventEncryption, EventIn, LiveKitTokenRequest, MatrixBackend,
    OpenIdToken, RoomSink, RoomSubjects, Subscription, ToDeviceDelivery, ToDeviceMessageIn,
    ToDeviceRecipient, ToDeviceSink,
};
use matrix_sdk::deserialized_responses::{
    AlgorithmInfo, DeviceLinkProblem, EncryptionInfo, RawAnySyncOrStrippedState, VerificationLevel,
    VerificationState,
};
use matrix_sdk::encryption::identities::{Device, UserIdentity};
use matrix_sdk::event_handler::EventHandlerDropGuard;
use matrix_sdk::room::{IncludeRelations, RelationsOptions};
use matrix_sdk::ruma;
use matrix_sdk::ruma::api::client::delayed_events::update_delayed_event::UpdateAction;
use matrix_sdk::ruma::api::client::delayed_events::{
    DelayParameters, delayed_state_event, update_delayed_event,
};
use matrix_sdk::ruma::api::client::state::{get_state_events, send_state_event};
use matrix_sdk::ruma::api::error::{ErrorKind, RetryAfter};
use matrix_sdk::ruma::events::relation::RelationType;
use matrix_sdk::ruma::events::{
    AnyStateEventContent, AnySyncMessageLikeEvent, AnyToDeviceEvent, AnyToDeviceEventContent,
    MessageLikeEventType, StateEventType, TimelineEventType,
};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{
    DeviceId, EventId, OwnedDeviceId, OwnedEventId, OwnedUserId, RoomId, UInt, UserId,
};
use matrix_sdk::{Client, Room, RoomMemberships};

use crate::rtc_requests;
use futures_util::{StreamExt, stream::FuturesUnordered};
use matrix_sdk_base::crypto::{CollectStrategy, OlmError, SessionRecipientCollectionError};
#[cfg(target_family = "wasm")]
use matrix_sdk_common::{
    executor::{JoinHandle, spawn},
    sleep::sleep,
};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
#[cfg(not(target_family = "wasm"))]
use tokio::{spawn, task::JoinHandle, time::sleep};

// The sticky duration for `m.rtc.member` comes from the core
// (`JoinSessionParams::sticky_duration_ms`), which re-sends the membership at
// half that interval to stay in the map.
//
// Diddy: upstream's host still refuses `send_delayed_sticky_event` (it waited
// for matrix-rust-sdk#6973), so the core joined without a dead man's switch on
// a 5 minute lifetime. matrix-sdk at the pinned rev has the fix: a raw send
// made sticky with `with_sticky_duration` and then delayed with `into_delayed`
// goes to MSC4140's `PUT .../delayed_event/{type}/{txn}` with the sticky
// duration in the body, so the delayed leave replaces the sticky membership
// when it fires (spec 038 R13). See `send_delayed_sticky_event`.

/// Diddy: whose media keys a call takes and which devices get ours.
///
/// Upstream hard-codes [`MediaKeyTrust::VerifiedOnly`]. That makes a call
/// silently mute whenever either side's device is not cross-signed: an old
/// Element Call client, a fresh login, anyone who skipped verification. Element
/// Web and Element Call exchange call keys with such devices by default, so
/// Diddy does too and keeps the strict mode as a setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaKeyTrust {
    /// Every device of the call's members that we can attribute, whether or
    /// not it is cross-signed, and whether or not ours is. Still refused: users
    /// we verified whose identity changed since, and devices of verified users
    /// that their owner did not sign (matrix-sdk's
    /// [`CollectStrategy::ErrorOnVerifiedUserProblem`], applied both ways).
    #[default]
    AllDevices,
    /// MSC4153: only devices cross-signed by their owner, and only while this
    /// device is cross-signed itself.
    VerifiedOnly,
}

impl MediaKeyTrust {
    /// How matrix-sdk picks the recipients of our media key.
    pub fn collect_strategy(self) -> CollectStrategy {
        match self {
            Self::AllDevices => CollectStrategy::ErrorOnVerifiedUserProblem,
            Self::VerifiedOnly => CollectStrategy::IdentityBasedStrategy,
        }
    }
}

/// Diddy: the process-wide [`MediaKeyTrust`]. Global rather than per backend
/// because `LiveKitCall::join` builds its backend itself; the app has one
/// setting for every account and one call at a time.
static VERIFIED_ONLY: AtomicBool = AtomicBool::new(false);

/// Diddy: sets whose media keys calls take and which devices get ours, from
/// the next key sent or received on.
pub fn set_media_key_trust(trust: MediaKeyTrust) {
    VERIFIED_ONLY.store(trust == MediaKeyTrust::VerifiedOnly, Ordering::Relaxed);
}

/// Diddy: the current [`MediaKeyTrust`].
pub fn media_key_trust() -> MediaKeyTrust {
    if VERIFIED_ONLY.load(Ordering::Relaxed) {
        MediaKeyTrust::VerifiedOnly
    } else {
        MediaKeyTrust::AllDevices
    }
}

/// Diddy: how long the transports a homeserver advertises are taken from
/// memory: finding out takes up to three requests, and every join does (#910).
const TRANSPORTS_FRESH: Duration = Duration::from_secs(60 * 60);

/// Diddy: the advertised transports by our user id, and when they were read.
/// Process-wide because every join builds its own backend.
static TRANSPORTS: LazyLock<StdMutex<HashMap<String, (Instant, Value)>>> =
    LazyLock::new(StdMutex::default);

fn known_transports(user_id: &str, now: Instant) -> Option<Value> {
    let known = TRANSPORTS.lock().unwrap_or_else(PoisonError::into_inner);
    let (read, transports) = known.get(user_id)?;
    (now.saturating_duration_since(*read) < TRANSPORTS_FRESH).then(|| transports.clone())
}

/// "None advertised" is asked again: it is what a server says before its calls
/// are set up.
fn keep_transports(user_id: &str, now: Instant, transports: &Value) {
    if transports.as_array().is_some_and(|all| !all.is_empty()) {
        TRANSPORTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user_id.to_owned(), (now, transports.clone()));
    }
}

/// Diddy: has the next join ask the homeserver for its transports, after one
/// that failed: they may have changed.
pub fn forget_rtc_transports() {
    TRANSPORTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// Diddy: decides what a call hears of the pre-2026 memberships in its room's
/// state, which do not say why they ended (#909).
pub trait MembershipFilter: Send + Sync {
    /// `events`, the memberships in the state of `room_id`, as the core is to
    /// see them, and how long that holds if they do not change.
    fn filter(&self, room_id: &str, events: Vec<EventIn>) -> (Vec<EventIn>, Option<Duration>);
}

/// Diddy: process-wide like [`VERIFIED_ONLY`], for the same reasons.
static MEMBERSHIP_FILTER: RwLock<Option<Arc<dyn MembershipFilter>>> = RwLock::new(None);
/// Diddy: the room for which the filter would answer differently now.
static REFILTER: LazyLock<watch::Sender<String>> =
    LazyLock::new(|| watch::Sender::new(String::new()));

/// Diddy: sets the filter of the call about to run, in place of the one before.
pub fn set_membership_filter(filter: Arc<dyn MembershipFilter>) {
    *MEMBERSHIP_FILTER
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Some(filter);
}

/// Diddy: removes `filter`, unless a newer call has set its own.
pub fn remove_membership_filter(filter: &Arc<dyn MembershipFilter>) {
    MEMBERSHIP_FILTER
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .take_if(|current| std::ptr::addr_eq(Arc::as_ptr(current), Arc::as_ptr(filter)));
}

/// Diddy: has the memberships of `room_id` filtered again although the room did
/// not change.
pub fn refilter_memberships(room_id: &str) {
    REFILTER.send_replace(room_id.to_owned());
}

/// Diddy: resolves once `room_id` is to be filtered again.
async fn refilter(asked: &mut watch::Receiver<String>, room_id: &str) {
    loop {
        if asked.changed().await.is_err() {
            return std::future::pending().await;
        }
        if *asked.borrow() == room_id {
            return;
        }
    }
}

/// Diddy: whether a media key from a device in `state` is taken under `trust`,
/// which is what the backend reports to the core as `sender_confirmed` (the
/// core keeps refusing unconfirmed senders, and cleartext and mismatched
/// devices whatever this says).
///
/// `owner_verified`: we verified the device's owner, so an unsigned device of
/// theirs is suspicious (a stolen password) rather than merely unverified.
fn key_sender_confirmed(
    trust: MediaKeyTrust,
    state: &VerificationState,
    owner_verified: bool,
) -> bool {
    match state {
        VerificationState::Verified => true,
        VerificationState::Unverified(level) => match level {
            // Cross-signed by an owner we have not verified: what MSC4153 asks.
            VerificationLevel::UnverifiedIdentity => true,
            // We verified them, and their identity changed since; refused in
            // both modes, as the sending side refuses them.
            VerificationLevel::VerificationViolation => false,
            VerificationLevel::UnsignedDevice => {
                trust == MediaKeyTrust::AllDevices && !owner_verified
            }
            // No device to attribute the message to, or a sender that does not
            // own it.
            VerificationLevel::None(_) | VerificationLevel::MismatchedSender => false,
        },
    }
}

/// Diddy: the [`VerificationState`] the SDK would have reported for a device
/// looked up after the fact.
fn device_verification_state(
    verified: bool,
    cross_signed: bool,
    owner_changed_identity: bool,
) -> VerificationState {
    if owner_changed_identity {
        VerificationState::Unverified(VerificationLevel::VerificationViolation)
    } else if verified {
        VerificationState::Verified
    } else if cross_signed {
        VerificationState::Unverified(VerificationLevel::UnverifiedIdentity)
    } else {
        VerificationState::Unverified(VerificationLevel::UnsignedDevice)
    }
}

/// Diddy: the recipients a refused collection blames, so that the rest of the
/// batch can still get the key: `(user, None)` stands for all of the user's
/// devices. `None` when the refusal is about this device or account (not
/// cross-signed, as [`MediaKeyTrust::VerifiedOnly`] requires), which no change
/// of recipients fixes.
fn blamed_recipients(
    error: &SessionRecipientCollectionError,
) -> Option<Vec<(OwnedUserId, Option<OwnedDeviceId>)>> {
    match error {
        SessionRecipientCollectionError::VerifiedUserHasUnsignedDevice(devices) => Some(
            devices
                .iter()
                .flat_map(|(user, devices)| {
                    devices
                        .iter()
                        .map(move |device| (user.clone(), Some(device.clone())))
                })
                .collect(),
        ),
        SessionRecipientCollectionError::VerifiedUserChangedIdentity(users) => {
            Some(users.iter().map(|user| (user.clone(), None)).collect())
        }
        _ => None,
    }
}

/// Diddy: whether `blamed` names the device `user`/`device`.
fn is_blamed(
    blamed: &[(OwnedUserId, Option<OwnedDeviceId>)],
    user: &UserId,
    device: &DeviceId,
) -> bool {
    blamed.iter().any(|(blamed_user, blamed_device)| {
        blamed_user == user && blamed_device.as_deref().is_none_or(|d| d == device)
    })
}

/// The collection error inside an SDK error, if that is what it is.
fn recipient_collection_error(
    error: &matrix_sdk::Error,
) -> Option<&SessionRecipientCollectionError> {
    match error {
        matrix_sdk::Error::OlmError(olm) => match &**olm {
            OlmError::SessionRecipientCollectionError(error) => Some(error),
            _ => None,
        },
        _ => None,
    }
}

/// An SDK error that may carry the server's standard error body.
trait ClientApiError: std::fmt::Display {
    fn client_api_error(&self) -> Option<&ruma::api::error::Error>;

    /// Whether our own crypto refused the recipients before anything was sent.
    fn refused_by_crypto(&self) -> bool {
        false
    }
}

impl ClientApiError for matrix_sdk::Error {
    fn client_api_error(&self) -> Option<&ruma::api::error::Error> {
        self.as_client_api_error()
    }

    /// The key-sharing strategy refused the recipients: our own device not
    /// cross-signed under [`MediaKeyTrust::VerifiedOnly`], or a verified peer's
    /// identity changed. Possible for an encrypted to-device send and for a
    /// room event's key share alike (the sticky membership included), though
    /// Diddy's clients share room keys with matrix-sdk's default
    /// `CollectStrategy::AllDevices`, which never refuses.
    fn refused_by_crypto(&self) -> bool {
        recipient_collection_error(self).is_some()
    }
}

impl ClientApiError for matrix_sdk::HttpError {
    fn client_api_error(&self) -> Option<&ruma::api::error::Error> {
        self.as_client_api_error()
    }
}

/// What the homeserver said, for the core to classify (034 R3, R7): the
/// `errcode`, the HTTP status and a rate limit's delay. The SDK's own request
/// config still retries underneath, bounded by [`rtc_request_config`].
fn sdk_backend_error(error: &impl ClientApiError) -> BackendError {
    let api_error = error.client_api_error();
    let kind = api_error.and_then(ruma::api::error::Error::error_kind);
    let retry_after_ms = match kind {
        Some(ErrorKind::LimitExceeded(limit)) => limit.retry_after.as_ref().map(|retry_after| {
            let delay = match retry_after {
                RetryAfter::Delay(delay) => *delay,
                RetryAfter::DateTime(at) => at
                    .duration_since(web_time::SystemTime::now())
                    .unwrap_or_default(),
            };
            delay.as_millis() as u64
        }),
        _ => None,
    };
    BackendError::with_matrix_error(
        kind.map(|kind| kind.errcode().to_string()),
        api_error.map(|error| error.status_code.as_u16()),
        error.to_string(),
    )
    .with_retry_after_ms(retry_after_ms)
}

/// A crypto refusal is decided here before anything is sent: final, and no
/// word on the homeserver, so it must not read as signalling unreachable (R3).
/// A refused membership fails the join rather than retrying to its deadline.
fn command_error(error: impl ClientApiError) -> CommandError {
    let backend = sdk_backend_error(&error);
    CommandError::Backend(if error.refused_by_crypto() {
        backend.permanent()
    } else {
        backend
    })
}

/// A request this backend could not even build: final, nothing to retry.
fn local_error(error: impl std::fmt::Display) -> CommandError {
    CommandError::ClientRejected(error.to_string())
}

/// [`command_error`] for the MSC4140 endpoints: `M_UNRECOGNIZED` is a
/// homeserver without the endpoint, `M_FORBIDDEN` one that switched it off
/// (matrix.org's "Sending delayed events has been disallowed"). Either makes
/// the core stop asking for the rest of the session.
fn delayed_command_error(error: matrix_sdk::HttpError) -> CommandError {
    match error.client_api_error_kind() {
        Some(ErrorKind::Unrecognized | ErrorKind::Forbidden) => {
            CommandError::DelayedEventsNotSupported(error.to_string())
        }
        _ => command_error(error),
    }
}

/// Diddy: whether a refused delayed sticky send means the homeserver lacks the
/// dedicated MSC4140 endpoint or has delayed events switched off, rather than
/// a failure worth retrying. Besides the errcodes of [`delayed_command_error`],
/// an endpoint the server does not route at all can come back as a bare 404 or
/// 405 with no Matrix error body.
fn delayed_sticky_unsupported(errcode: Option<&str>, status: Option<u16>) -> bool {
    match errcode {
        Some(errcode) => matches!(errcode, "M_UNRECOGNIZED" | "M_FORBIDDEN"),
        None => matches!(status, Some(404 | 405)),
    }
}

/// [`delayed_command_error`] for the delayed sticky send, which fails with the
/// SDK's own error rather than a bare HTTP one.
fn delayed_sticky_command_error(error: matrix_sdk::Error) -> CommandError {
    let api_error = error.client_api_error();
    let errcode = api_error
        .and_then(ruma::api::error::Error::error_kind)
        .map(|kind| kind.errcode().to_string());
    let status = api_error.map(|api_error| api_error.status_code.as_u16());
    if delayed_sticky_unsupported(errcode.as_deref(), status) {
        CommandError::DelayedEventsNotSupported(error.to_string())
    } else {
        command_error(error)
    }
}

fn backend_error(error: impl std::fmt::Display) -> BackendError {
    BackendError::new(error.to_string())
}

/// Ruma owns the wire spelling: the core's `m.rtc.member` becomes the MSC4143
/// id and follows the stable one once ruma flips.
fn wire_event_type(event_type: String) -> MessageLikeEventType {
    MessageLikeEventType::from(event_type)
}

/// Bounded request behaviour for RTC signalling sends, kept inside the core's
/// 30 s attempt deadline (034 R2): the core's outbox does the retrying. The
/// SDK's one retry resends the same request, so the same transaction id, and
/// cannot duplicate an event whose first attempt landed but timed out. 10 s
/// is far past a large homeserver's send time (250–700 ms, tail to ~3 s);
/// two attempts with the SDK's 500 ms backoff fit in about 21 s. A rate limit
/// still makes the SDK wait the server's `Retry-After` before its retry.
fn rtc_request_config() -> matrix_sdk::config::RequestConfig {
    matrix_sdk::config::RequestConfig::new()
        .timeout(Duration::from_secs(10))
        .retry_limit(2)
}

/// How long wakes are coalesced before a room's subjects are re-read: a sync
/// that touches the room can wake twice, and each re-read is a state fetch.
const WAKE_DEBOUNCE: Duration = Duration::from_millis(250);

/// How long to wait before re-reading a subject whose fetch failed.
const RETRY_AFTER: Duration = Duration::from_secs(5);

/// A [`MatrixBackend`] over a logged-in `matrix_sdk::Client`. Clone-cheap.
#[derive(Clone)]
pub struct SdkMatrixBackend {
    client: Client,
}

impl SdkMatrixBackend {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// The homeserver's `unstable_features` that are on, as `RtcClient::msc_support`
    /// takes them (spec 038 R45).
    pub async fn server_features(&self) -> Result<Vec<String>, BackendError> {
        Ok(self
            .client
            .unstable_features()
            .await
            .map_err(backend_error)?
            .into_iter()
            .map(|feature| feature.to_string())
            .collect())
    }

    fn room(&self, room_id: &str) -> Result<Room, CommandError> {
        let room_id = RoomId::parse(room_id).map_err(local_error)?;
        // The client knows the room; one it does not know is final (R3).
        self.client.get_room(&room_id).ok_or_else(|| {
            CommandError::Backend(
                BackendError::new(format!("room {room_id} not found")).permanent(),
            )
        })
    }

    fn room_for_read(&self, room_id: &str) -> Result<Room, BackendError> {
        self.room(room_id).map_err(backend_error)
    }

    /// Send a plain message-like room event, bounded like every other RTC send.
    /// `send_raw` encrypts in an encrypted room like any other message send.
    async fn send_room_message(
        &self,
        room: &Room,
        event_type: &str,
        content: &Value,
    ) -> Result<String, CommandError> {
        let response = room
            .send_raw(event_type, content)
            .with_request_config(rtc_request_config())
            .await
            .map_err(command_error)?;
        Ok(response.response.event_id.to_string())
    }
}

/// What the client's decryption metadata says, as the backend reports it.
///
/// MSC4153 asks whether the sending device is cross-signed, not whether we
/// trust its owner: an unverified *identity* still signs its own devices.
/// States that leave the device unattributable count as not cross-signed.
///
/// Diddy: used for room events, whose `sender_confirmed` the core does not
/// read; media keys arrive to-device and go through [`to_device_encryption`].
fn event_encryption(info: Option<&EncryptionInfo>) -> EventEncryption {
    let Some(info) = info else {
        return EventEncryption::Cleartext;
    };
    let cross_signed = !matches!(
        info.verification_state,
        VerificationState::Unverified(
            VerificationLevel::UnsignedDevice
                | VerificationLevel::None(_)
                | VerificationLevel::MismatchedSender
        )
    );
    EventEncryption::Encrypted {
        sender_device_id: info.sender_device.as_ref().map(|d| d.to_string()),
        sender_confirmed: Some(cross_signed),
    }
}

/// Whether the SDK's verdict on the sending device is still provisional: the
/// device was not in the store, or it was (an Olm message carries its own
/// device keys) but the sender's cross-signing identity was not downloaded
/// yet, so "unsigned" may only mean "not checked yet".
async fn sender_trust_pending(client: &Client, info: &EncryptionInfo) -> bool {
    match info.verification_state {
        VerificationState::Unverified(VerificationLevel::None(
            DeviceLinkProblem::MissingDevice,
        )) => true,
        VerificationState::Unverified(VerificationLevel::UnsignedDevice) => client
            .encryption()
            .get_user_identity(&info.sender)
            .await
            .ok()
            .flatten()
            .is_none(),
        _ => false,
    }
}

/// Diddy: [`event_encryption`] for a to-device message, the carrier of media
/// keys, with `sender_confirmed` under the current [`MediaKeyTrust`]
/// ([`key_sender_confirmed`]) instead of "cross-signed".
async fn to_device_encryption(client: &Client, info: &EncryptionInfo) -> EventEncryption {
    let unsigned = matches!(
        info.verification_state,
        VerificationState::Unverified(VerificationLevel::UnsignedDevice)
    );
    let owner_verified = unsigned
        && client
            .encryption()
            .get_user_identity(&info.sender)
            .await
            .ok()
            .flatten()
            .is_some_and(|owner| owner.is_verified());
    EventEncryption::Encrypted {
        sender_device_id: info.sender_device.as_ref().map(|d| d.to_string()),
        sender_confirmed: Some(key_sender_confirmed(
            media_key_trust(),
            &info.verification_state,
            owner_verified,
        )),
    }
}

/// [`to_device_encryption`] for a device looked up after the fact.
fn device_encryption(device: &Device, owner: Option<&UserIdentity>) -> EventEncryption {
    let state = device_verification_state(
        device.is_verified(),
        device.is_cross_signed_by_owner(),
        owner.is_some_and(UserIdentity::has_verification_violation),
    );
    let owner_verified = owner.is_some_and(UserIdentity::is_verified);
    EventEncryption::Encrypted {
        sender_device_id: Some(device.device_id().to_string()),
        sender_confirmed: Some(key_sender_confirmed(
            media_key_trust(),
            &state,
            owner_verified,
        )),
    }
}

/// The decryption information of a to-device message whose sender trust was
/// pending ([`sender_trust_pending`]), after querying the sender's keys.
///
/// A peer who joins a call right after joining the room sends its media key
/// before our client has queried its keys; reported as-is, the library reads
/// that as "not cross-signed" and refuses the key for good. One keys query
/// for the sender settles it; a failed query reports the message as the SDK
/// did.
async fn resolve_to_device_encryption(client: &Client, info: &EncryptionInfo) -> EventEncryption {
    let AlgorithmInfo::OlmV1Curve25519AesSha2 {
        curve25519_public_key_base64: sender_key,
    } = &info.algorithm_info
    else {
        return to_device_encryption(client, info).await;
    };
    let encryption = client.encryption();
    if let Err(error) = encryption.request_user_identity(&info.sender).await {
        log::warn!(
            "could not query {}'s keys for a to-device message from them ({error}); reporting \
             it as decrypted",
            info.sender,
        );
        return to_device_encryption(client, info).await;
    }
    let owner = encryption
        .get_user_identity(&info.sender)
        .await
        .ok()
        .flatten();
    let device = encryption
        .get_user_devices(&info.sender)
        .await
        .ok()
        .and_then(|devices| {
            devices.devices().find(|device| {
                device
                    .curve25519_key()
                    .is_some_and(|key| key.to_base64() == *sender_key)
            })
        });
    match device {
        Some(device) => device_encryption(&device, owner.as_ref()),
        None => to_device_encryption(client, info).await,
    }
}

#[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl MatrixBackend for SdkMatrixBackend {
    fn own_user_id(&self) -> String {
        self.client
            .user_id()
            .map(|id| id.to_string())
            .unwrap_or_default()
    }

    fn own_device_id(&self) -> String {
        self.client
            .device_id()
            .map(|id| id.to_string())
            .unwrap_or_default()
    }

    /// `duration_ms` is the core's value, not a constant of ours: it schedules
    /// the refresh against exactly this lifetime.
    async fn send_sticky_event(
        &self,
        room_id: String,
        event_type: String,
        content: Value,
        duration_ms: u64,
    ) -> Result<String, CommandError> {
        let room = self.room(&room_id)?;
        let event_type = wire_event_type(event_type).to_string();
        let response = room
            .send_raw(&event_type, &content)
            .with_sticky_duration(Duration::from_millis(duration_ms))
            .with_request_config(rtc_request_config())
            .await
            .map_err(command_error)?;
        Ok(response.response.event_id.to_string())
    }

    async fn send_delayed_state_event(
        &self,
        room_id: String,
        event_type: String,
        state_key: String,
        content: Value,
        delay_ms: u64,
    ) -> Result<String, CommandError> {
        let room_id = RoomId::parse(&room_id).map_err(local_error)?;
        let delay = DelayParameters::Timeout {
            timeout: Duration::from_millis(delay_ms),
        };
        let raw = serde_json::value::to_raw_value(&content).map_err(local_error)?;
        // NOTE the argument order: `state_key` comes *before* `event_type`
        // here, unlike every other ruma send.
        let request = delayed_state_event::msc4140::Request::new_raw(
            room_id,
            state_key,
            StateEventType::from(event_type),
            delay,
            Raw::<AnyStateEventContent>::from_json(raw),
        );
        // Returns the MSC4140 delay id, which is what restart/cancel take.
        Ok(self
            .client
            .send(request)
            .with_request_config(rtc_request_config())
            .await
            .map_err(delayed_command_error)?
            .delay_id)
    }

    /// Diddy: the dead man's switch of the spec-current format. The delayed
    /// leave is prepared like the membership itself (encrypted in an encrypted
    /// room), made sticky for as long as the join would stay in the sticky map,
    /// and scheduled on the homeserver; the core keeps restarting it while we
    /// are alive. Returns the MSC4140 delay id.
    async fn send_delayed_sticky_event(
        &self,
        room_id: String,
        event_type: String,
        content: Value,
        sticky_duration_ms: u64,
        delay_ms: u64,
    ) -> Result<String, CommandError> {
        let room = self.room(&room_id)?;
        let event_type = wire_event_type(event_type).to_string();
        let response = room
            .send_raw(&event_type, &content)
            .with_sticky_duration(Duration::from_millis(sticky_duration_ms))
            .into_delayed(Duration::from_millis(delay_ms))
            .with_request_config(rtc_request_config())
            .await
            .map_err(delayed_sticky_command_error)?;
        Ok(response.delay_id)
    }

    async fn restart_delayed_event(
        &self,
        _room_id: String,
        delay_id: String,
    ) -> Result<(), CommandError> {
        // MSC4140's "heartbeat ping": one request, never a moment with no
        // delayed leave armed.
        let request =
            update_delayed_event::msc4140_v1::Request::new(delay_id, UpdateAction::Restart);
        self.client
            .send(request)
            .with_request_config(rtc_request_config())
            .await
            .map_err(delayed_command_error)?;
        Ok(())
    }

    async fn cancel_delayed_event(
        &self,
        _room_id: String,
        delay_id: String,
    ) -> Result<(), CommandError> {
        let request =
            update_delayed_event::msc4140_v1::Request::new(delay_id, UpdateAction::Cancel);
        self.client
            .send(request)
            .with_request_config(rtc_request_config())
            .await
            .map_err(delayed_command_error)?;
        Ok(())
    }

    async fn send_to_device_message(
        &self,
        recipients: Vec<ToDeviceRecipient>,
        message_type: String,
        content: Value,
    ) -> Result<Vec<ToDeviceDelivery>, CommandError> {
        // Olm-encrypted, to exactly the devices that published the memberships;
        // no `"*"` fan-out. One SDK call for the batch, which answers with the
        // devices it could not reach — the per-recipient outcome the core needs.
        let encryption = self.client.encryption();
        let mut devices = Vec::with_capacity(recipients.len());
        let mut unknown = Vec::new();
        self.query_unknown_devices(&recipients).await;

        for recipient in &recipients {
            let user = match UserId::parse(&recipient.user_id) {
                Ok(user) => user,
                Err(error) => {
                    unknown.push(ToDeviceDelivery::failed(
                        recipient.clone(),
                        format!("unparseable user id: {error}"),
                    ));
                    continue;
                }
            };
            let device_id = <&DeviceId>::from(recipient.device_id.as_str());

            match encryption.get_device(&user, device_id).await {
                Ok(Some(device)) => devices.push(device),
                Ok(None) => unknown.push(ToDeviceDelivery::failed(
                    recipient.clone(),
                    "no such known device",
                )),
                Err(error) => unknown.push(ToDeviceDelivery::failed(
                    recipient.clone(),
                    format!("could not look up the device: {error}"),
                )),
            }
        }

        if devices.is_empty() {
            return Ok(unknown);
        }

        let raw: Raw<AnyToDeviceEventContent> =
            Raw::new(&content).map_err(local_error)?.cast_unchecked();
        // Diddy: the strategy follows the media key setting (`MediaKeyTrust`).
        let strategy = media_key_trust().collect_strategy();
        let mut deliveries = unknown;
        // Diddy: `send_encrypted` sends once more if the access token had expired (#839).
        let sent = diddy_to_device::send_encrypted(
            &self.client,
            devices.iter().collect(),
            &message_type,
            raw.clone(),
            strategy.clone(),
        )
        .await;
        let failures = match sent {
            Ok(failures) => failures,
            Err(error) => {
                // Diddy: a refusal that blames some recipients (a verified
                // user's identity changed) costs only them the key; the rest
                // of the batch is sent again without them. A refusal that
                // blames nobody, or everybody, stays the batch's error.
                let blamed = recipient_collection_error(&error).and_then(blamed_recipients);
                let Some(blamed) = blamed.filter(|blamed| {
                    devices
                        .iter()
                        .any(|d| !is_blamed(blamed, d.user_id(), d.device_id()))
                }) else {
                    return Err(command_error(error));
                };
                let (refused, rest): (Vec<_>, Vec<_>) = devices
                    .into_iter()
                    .partition(|d| is_blamed(&blamed, d.user_id(), d.device_id()));
                log::warn!(
                    "to-device {message_type}: not sending the key to {} device(s): {error}",
                    refused.len(),
                );
                deliveries.extend(refused.iter().map(|device| {
                    ToDeviceDelivery::failed(
                        ToDeviceRecipient::new(
                            device.user_id().as_str(),
                            device.device_id().as_str(),
                        ),
                        error.to_string(),
                    )
                }));
                devices = rest;
                diddy_to_device::send_encrypted(
                    &self.client,
                    devices.iter().collect(),
                    &message_type,
                    raw,
                    strategy,
                )
                .await
                .map_err(command_error)?
            }
        };

        for device in &devices {
            let recipient =
                ToDeviceRecipient::new(device.user_id().as_str(), device.device_id().as_str());
            let failed = failures
                .iter()
                .any(|(user, dev)| user == device.user_id() && dev == device.device_id());
            deliveries.push(if failed {
                // Withheld by the strategy, no Olm session, or the homeserver
                // refused the request: the SDK does not say which.
                ToDeviceDelivery::failed(recipient, "the key could not be delivered to this device")
            } else {
                ToDeviceDelivery::sent(recipient)
            });
        }

        if !failures.is_empty() {
            log::warn!(
                "to-device {message_type}: {} of {} device(s) did not receive the key",
                failures.len(),
                devices.len(),
            );
        }
        Ok(deliveries)
    }

    async fn send_state_event(
        &self,
        room_id: String,
        event_type: String,
        state_key: String,
        content: Value,
    ) -> Result<String, CommandError> {
        let room = self.room(&room_id)?;
        // Bounded by `rtc_request_config`: the pre-sticky membership comes
        // through here, as time-critical as the sticky one. The type is
        // normalised through ruma, which registers `m.rtc.slot` as
        // an alias of the MSC4143 id.
        let raw = serde_json::value::to_raw_value(&content).map_err(local_error)?;
        let request = send_state_event::v3::Request::new_raw(
            room.room_id().to_owned(),
            StateEventType::from(event_type),
            state_key,
            Raw::<AnyStateEventContent>::from_json(raw),
        );
        let response = self
            .client
            .send(request)
            .with_request_config(rtc_request_config())
            .await
            .map_err(command_error)?;
        Ok(response.event_id.to_string())
    }

    async fn send_room_event(
        &self,
        room_id: String,
        event_type: String,
        content: Value,
    ) -> Result<String, CommandError> {
        let room = self.room(&room_id)?;
        self.send_room_message(&room, &event_type, &content).await
    }

    async fn redact_event(
        &self,
        room_id: String,
        event_id: String,
        reason: Option<String>,
    ) -> Result<(), CommandError> {
        let room = self.room(&room_id)?;
        let event_id = EventId::parse(&event_id).map_err(local_error)?;
        room.redact(&event_id, reason.as_deref(), None)
            .await
            .map_err(command_error)?;
        Ok(())
    }

    async fn subscribe_room(
        &self,
        room_id: String,
        subjects: RoomSubjects,
        sink: Arc<dyn RoomSink>,
    ) -> Result<Arc<dyn Subscription>, BackendError> {
        let room = self.room_for_read(&room_id)?;

        let mut guards = Vec::new();
        if !subjects.timeline_event_types.is_empty() {
            let handle = register_timeline_receiver(
                &room,
                sink.clone(),
                subjects.timeline_event_types.clone(),
            );
            guards.push(self.client.event_handler_drop_guard(handle));
        }

        let task = spawn(feed_room_subjects(room, subjects, sink));
        Ok(Arc::new(SdkSubscription::new(task, guards)))
    }

    async fn subscribe_to_device(
        &self,
        event_types: Vec<String>,
        sink: Arc<dyn ToDeviceSink>,
    ) -> Result<Arc<dyn Subscription>, BackendError> {
        // Raw rather than typed: ruma has no event for the MSC4143 rewrite nor
        // for the legacy key type, and a typed handler silently never fires
        // when the content does not match its model.
        let event_types = Arc::new(event_types);
        let client = self.client.clone();
        let handle = self.client.add_event_handler(
            move |event: Raw<AnyToDeviceEvent>, encryption_info: Option<EncryptionInfo>| {
                let sink = sink.clone();
                let event_types = event_types.clone();
                let client = client.clone();
                async move {
                    let Some(event_type) = event.get_field::<String>("type").ok().flatten() else {
                        return;
                    };
                    if !event_types.contains(&event_type) {
                        return;
                    }
                    let sender = encryption_info
                        .as_ref()
                        .map(|info| info.sender.to_string())
                        .or_else(|| event.get_field::<String>("sender").ok().flatten());
                    let (Some(sender), Ok(Some(content))) =
                        (sender, event.get_field::<Value>("content"))
                    else {
                        log::warn!(
                            "ignoring a {event_type} to-device message with no sender or content"
                        );
                        return;
                    };
                    log::debug!(
                        "to-device {event_type} from {sender}: {:?}",
                        encryption_info
                            .as_ref()
                            .map(|info| (&info.verification_state, &info.sender_device))
                    );
                    let deliver = move |encryption| {
                        sink.on_to_device_message(ToDeviceMessageIn {
                            sender,
                            event_type,
                            content,
                            encryption,
                        })
                    };
                    match encryption_info {
                        // A keys query inside the handler would stall the sync
                        // loop; resolve it on the side.
                        Some(info) if sender_trust_pending(&client, &info).await => {
                            spawn(async move {
                                deliver(resolve_to_device_encryption(&client, &info).await)
                            });
                        }
                        Some(info) => deliver(to_device_encryption(&client, &info).await),
                        None => deliver(EventEncryption::Cleartext),
                    }
                }
            },
        );
        let guard = self.client.event_handler_drop_guard(handle);
        Ok(Arc::new(SdkSubscription::new(
            spawn(std::future::pending()),
            vec![guard],
        )))
    }

    async fn relations(
        &self,
        room_id: String,
        event_id: String,
        rel_type: String,
        event_type: String,
    ) -> Result<Vec<EventIn>, BackendError> {
        let room = self.room_for_read(&room_id)?;
        let target = OwnedEventId::try_from(event_id.as_str()).map_err(backend_error)?;
        let options = RelationsOptions {
            limit: Some(UInt::from(RELATIONS_LOOKUP_LIMIT)),
            include_relations: IncludeRelations::RelationsOfTypeAndEventType(
                RelationType::from(rel_type.as_str()),
                TimelineEventType::from(event_type.as_str()),
            ),
            ..RelationsOptions::default()
        };
        let wanted = std::slice::from_ref(&event_type);
        let relations = room
            .relations(target, options)
            .await
            .map_err(backend_error)?;
        Ok(relations
            .chunk
            .iter()
            .filter_map(|event| {
                match timeline_ingest_from_raw(
                    event.raw(),
                    event.encryption_info().map(Arc::as_ref),
                    wanted,
                ) {
                    Some(TimelineIngest::Event(event)) => Some(event),
                    _ => None,
                }
            })
            .collect())
    }

    async fn openid_token(&self) -> Result<OpenIdToken, BackendError> {
        let response = self
            .client
            .account()
            .request_openid_token()
            .await
            .map_err(backend_error)?;
        Ok(OpenIdToken {
            access_token: response.access_token.into(),
            token_type: response.token_type.to_string(),
            matrix_server_name: response.matrix_server_name.to_string(),
            expires_in: response.expires_in.as_secs(),
        })
    }

    /// Ruma selects the v1 or unstable path based on the server's advertised features.
    async fn livekit_token(&self, request: &LiveKitTokenRequest) -> Result<String, BackendError> {
        use ruma::api::client::rtc::livekit::get_token::v1 as get_token;

        let room_id = RoomId::parse(&request.room_id).map_err(|e| backend_error(e).permanent())?;
        let mut sdk_request = get_token::Request::new(
            request.url.clone(),
            room_id,
            request.slot_id.clone(),
            request.member_id.clone(),
        );
        sdk_request.server_name = request
            .server_name
            .as_deref()
            .map(ruma::ServerName::parse)
            .transpose()
            .map_err(|e| backend_error(e).permanent())?;
        let response = self
            .client
            .send(sdk_request)
            .await
            .map_err(|error| sdk_backend_error(&error))?;
        Ok(response.jwt)
    }

    /// The array exactly as the homeserver serves it (see [`rtc_requests`]):
    /// the v1 endpoint, else the unstable one, else the SDK's discovery, which
    /// falls back to the well-known `rtc_foci`. Nothing discovered is an empty
    /// array ("none advertised"); a failed request stays an error rather than
    /// reading as "none".
    ///
    /// Diddy: asked once an hour, see [`TRANSPORTS`].
    async fn rtc_transports(&self) -> Result<Value, BackendError> {
        let user_id = self.own_user_id();
        if let Some(known) = known_transports(&user_id, Instant::now()) {
            return Ok(known);
        }
        let transports = self.discover_rtc_transports().await?;
        keep_transports(&user_id, Instant::now(), &transports);
        Ok(transports)
    }
}

impl SdkMatrixBackend {
    /// Asks for the keys of the recipients whose device is not in the crypto
    /// store, before giving up on delivering a media key to them. Routine on
    /// the first key we send a peer, and likely on the pre-sticky path, where
    /// nothing has forced a `/keys/query` yet.
    ///
    /// Diddy: one query per user as upstream, which is all the SDK offers, but
    /// not one after the other: the call only connects once they are done
    /// (#910).
    async fn query_unknown_devices(&self, recipients: &[ToDeviceRecipient]) {
        let encryption = self.client.encryption();
        let mut unknown: HashSet<OwnedUserId> = HashSet::new();
        for recipient in recipients {
            let Ok(user) = UserId::parse(&recipient.user_id) else {
                continue;
            };
            let device_id = <&DeviceId>::from(recipient.device_id.as_str());
            if matches!(encryption.get_device(&user, device_id).await, Ok(None)) {
                unknown.insert(user);
            }
        }
        let mut unknown = unknown.into_iter();
        let mut queries = FuturesUnordered::new();
        loop {
            while queries.len() < KEY_QUERIES_AT_ONCE
                && let Some(user) = unknown.next()
            {
                log::debug!("querying the keys of {user} for a media key");
                let client = self.client.clone();
                queries.push(async move {
                    if let Err(error) = client.encryption().request_user_identity(&user).await {
                        log::warn!("keys query for {user} failed: {error}");
                    }
                });
            }
            if queries.next().await.is_none() {
                return;
            }
        }
    }

    async fn discover_rtc_transports(&self) -> Result<Value, BackendError> {
        if let Some(transports) = rtc_requests::transports(&self.client).await? {
            return Ok(transports);
        }
        let transports = self
            .client
            .discover_rtc_transports()
            .await
            .map_err(backend_error)?
            .unwrap_or_default();
        serde_json::to_value(transports).map_err(backend_error)
    }
}

/// Diddy: `/keys/query` requests on the way at the same time.
const KEY_QUERIES_AT_ONCE: usize = 8;

/// Relations asked for per event; a call wants one raised hand per member.
const RELATIONS_LOOKUP_LIMIT: u32 = 50;

/// A subscription that aborts its task and drops its handler guards on cancel.
struct SdkSubscription {
    live: StdMutex<Option<(JoinHandle<()>, Vec<EventHandlerDropGuard>)>>,
}

impl SdkSubscription {
    fn new(task: JoinHandle<()>, guards: Vec<EventHandlerDropGuard>) -> Self {
        Self {
            live: StdMutex::new(Some((task, guards))),
        }
    }
}

impl Subscription for SdkSubscription {
    fn cancel(&self) {
        if let Some((task, guards)) = self.live.lock().ok().and_then(|mut live| live.take()) {
            task.abort();
            drop(guards);
        }
    }
}

impl Drop for SdkSubscription {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Whether a wake source's `recv()` means "keep going": a lagged receiver
/// still means something changed.
fn keep_going<T>(result: Result<T, RecvError>) -> bool {
    matches!(result, Ok(_) | Err(RecvError::Lagged(_)))
}

/// Delivers the room's subjects: the current sets first, then again on every
/// sync that touches the room. Each delivery is the complete set; the core
/// replaces rather than merges. A subject whose read failed is skipped for
/// that round and retried, so a failed slot fetch never reads as "no slots".
async fn feed_room_subjects(room: Room, subjects: RoomSubjects, sink: Arc<dyn RoomSink>) {
    let room_id = room.room_id().to_string();
    log::info!("[{room_id}] room subscription started");

    let mut sticky = room.sticky_events().subscribe();
    let mut updates = room.subscribe_to_updates();
    let mut refilters = REFILTER.subscribe();

    loop {
        let Emitted {
            all_read,
            filter_again,
        } = emit_room_subjects(&room, &subjects, &sink).await;

        let woken = tokio::select! {
            result = sticky.recv() => keep_going(result),
            result = updates.recv() => keep_going(result),
            _ = sleep(RETRY_AFTER), if !all_read => true,
            () = refilter(&mut refilters, &room_id) => true,
            _ = sleep(filter_again.unwrap_or_default()), if filter_again.is_some() => true,
        };
        if !woken {
            break;
        }
        sleep(WAKE_DEBOUNCE).await;
    }

    log::info!("[{room_id}] room subscription stopped");
}

/// Diddy: what came of [`emit_room_subjects`].
struct Emitted {
    /// Whether every read succeeded.
    all_read: bool,
    /// When the [`MembershipFilter`] wants to be asked again.
    filter_again: Option<Duration>,
}

/// One delivery of every subject, in the order the feeder wants them:
/// encryption, state, members, sticky.
async fn emit_room_subjects(
    room: &Room,
    subjects: &RoomSubjects,
    sink: &Arc<dyn RoomSink>,
) -> Emitted {
    let room_id = room.room_id().to_string();
    let mut all_read = true;
    let mut filter_again = None;

    match room.latest_encryption_state().await {
        Ok(state) => sink.on_encryption(state.is_encrypted()),
        Err(error) => {
            log::warn!("[{room_id}] failed to read room encryption state: {error}");
            all_read = false;
        }
    }

    // A type the SDK store already holds is read from it; one fetch answers
    // every other requested type, each delivered under its own type: the
    // library tells the spellings apart, not us.
    for event_type in &subjects.state_event_types {
        if held_by_store(event_type) {
            // Diddy: a failed read must not read as "nobody is in the call",
            // which ends a one-to-one call (#909).
            let Some(mut events) = store_state_snapshot(room, event_type).await else {
                all_read = false;
                continue;
            };
            let filter = MEMBERSHIP_FILTER
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(filter) = filter {
                (events, filter_again) = filter.filter(&room_id, events);
            }
            sink.on_state_events(event_type.clone(), events);
        }
    }
    let fetched: Vec<&String> = subjects
        .state_event_types
        .iter()
        .filter(|event_type| !held_by_store(event_type))
        .collect();
    if !fetched.is_empty() {
        match state_snapshot(room, &fetched).await {
            Some(events) => {
                for event_type in fetched {
                    let of_type = events
                        .iter()
                        .filter(|event| &event.event_type == event_type)
                        .cloned()
                        .collect();
                    sink.on_state_events(event_type.clone(), of_type);
                }
            }
            None => all_read = false,
        }
    }

    match room.members(RoomMemberships::JOIN).await {
        Ok(members) => sink.on_joined_members(
            members
                .into_iter()
                .map(|member| member.user_id().to_string())
                .collect(),
        ),
        Err(error) => {
            log::warn!("[{room_id}] failed to read room members: {error}");
            all_read = false;
        }
    }

    sink.on_sticky_events(sticky_snapshot(room));

    Emitted {
        all_read,
        filter_again,
    }
}

/// The room's live sticky events, raw. The sticky map only files plaintext
/// and successfully decrypted events, so the presence of decryption metadata
/// is exactly whether the event arrived encrypted.
fn sticky_snapshot(room: &Room) -> Vec<EventIn> {
    let room_id = room.room_id().to_string();
    room.sticky_events()
        .live()
        .into_iter()
        .filter_map(|entry| {
            let event_type = entry.key.event_type.to_string();
            let content: Value = match entry.raw().get_field("content") {
                Ok(Some(content)) => content,
                _ => {
                    log::warn!(
                        "[{room_id}] ignoring an {event_type} sticky with no content object \
                         (sticky key {})",
                        entry.key.sticky_key,
                    );
                    return None;
                }
            };
            let origin_server_ts = entry
                .raw()
                .get_field::<u64>("origin_server_ts")
                .ok()
                .flatten()
                .unwrap_or(0);
            Some(EventIn {
                event_id: entry.event_id.to_string(),
                sender: entry.key.sender.to_string(),
                event_type,
                state_key: None,
                origin_server_ts,
                content,
                encryption: event_encryption(entry.encryption_info().map(Arc::as_ref)),
            })
        })
        .collect()
}

/// The room's state events of `event_types` (in practice the `m.rtc.slot`
/// spellings), or `None` when it could not be read.
///
/// Asks the homeserver (`GET /rooms/{id}/state`) instead of the SDK's store:
/// the store only holds the types in sliding sync's `required_state`, which
/// does not include the slot type, so it would report every room as slotless
/// — and that closes every session. A failed fetch is `None`, never "none".
async fn state_snapshot(room: &Room, event_types: &[&String]) -> Option<Vec<EventIn>> {
    let room_id = room.room_id().to_string();
    let request = get_state_events::v3::Request::new(room.room_id().to_owned());
    let response = match room.client().send(request).await {
        Ok(response) => response,
        Err(error) => {
            log::warn!("[{room_id}] failed to fetch room state: {error}");
            return None;
        }
    };

    let events: Vec<EventIn> = response
        .room_state
        .into_iter()
        .filter_map(|raw| {
            let event_type = raw.get_field::<String>("type").ok().flatten()?;
            if !event_types.iter().any(|wanted| **wanted == event_type) {
                return None;
            }
            Some(EventIn {
                event_id: raw.get_field("event_id").ok().flatten()?,
                sender: raw.get_field("sender").ok().flatten()?,
                event_type,
                state_key: raw.get_field("state_key").ok().flatten(),
                origin_server_ts: raw
                    .get_field("origin_server_ts")
                    .ok()
                    .flatten()
                    .unwrap_or(0),
                content: raw
                    .get_field("content")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                encryption: EventEncryption::Cleartext,
            })
        })
        .collect();

    log::debug!(
        "[{room_id}] room state fetched: {} event(s) of {event_types:?}",
        events.len(),
    );
    Some(events)
}

/// Whether the SDK store keeps `event_type` current on its own, so it is read
/// from there rather than fetched: `m.call.member` (the pre-sticky Element
/// Call membership) is in sliding sync's default `required_state`.
fn held_by_store(event_type: &str) -> bool {
    StateEventType::from(event_type) == StateEventType::CallMember
}

/// The room's state of `event_type`, raw, from the SDK store. Stripped state
/// belongs to a room we are only invited to and carries no `origin_server_ts`,
/// so it is skipped. Diddy: `None` when it could not be read.
async fn store_state_snapshot(room: &Room, event_type: &str) -> Option<Vec<EventIn>> {
    let room_id = room.room_id().to_string();
    let raw = match room
        .get_state_events(StateEventType::from(event_type))
        .await
    {
        Ok(raw) => raw,
        Err(error) => {
            log::warn!("[{room_id}] could not read {event_type} state: {error}");
            return None;
        }
    };
    let events = raw
        .into_iter()
        .filter_map(|state| {
            let RawAnySyncOrStrippedState::Sync(raw) = state else {
                return None;
            };
            Some(EventIn {
                event_id: raw.get_field("event_id").ok().flatten()?,
                sender: raw.get_field("sender").ok().flatten()?,
                event_type: event_type.to_owned(),
                state_key: raw.get_field("state_key").ok().flatten(),
                origin_server_ts: raw.get_field("origin_server_ts").ok().flatten()?,
                content: raw.get_field("content").ok().flatten()?,
                encryption: EventEncryption::Cleartext,
            })
        })
        .collect();
    Some(events)
}

/// A timeline event as the feeder takes it, or a redaction.
#[derive(Clone, Debug)]
pub enum TimelineIngest {
    Event(EventIn),
    /// A redaction, by the id of the event it redacts.
    Redacted {
        event_id: String,
    },
}

/// A redaction, or an event whose type is in `event_types`; `None` otherwise.
///
/// Generic over the `Raw` payload because the SDK hands the same JSON out under
/// different type parameters. The redaction target is read from both places
/// the room versions put it (`redacts` before v11, `content.redacts` from v11).
pub fn timeline_ingest_from_raw<T>(
    raw: &Raw<T>,
    encryption_info: Option<&EncryptionInfo>,
    event_types: &[String],
) -> Option<TimelineIngest> {
    let event_type: String = raw.get_field("type").ok().flatten()?;
    match event_type.as_str() {
        "m.room.redaction" => {
            let redacts: Option<String> = raw.get_field("redacts").ok().flatten().or_else(|| {
                raw.get_field::<Value>("content")
                    .ok()
                    .flatten()
                    .and_then(|content| content.get("redacts")?.as_str().map(str::to_owned))
            });
            redacts.map(|event_id| TimelineIngest::Redacted { event_id })
        }
        _ if event_types.contains(&event_type) => Some(TimelineIngest::Event(EventIn {
            event_id: raw.get_field("event_id").ok().flatten()?,
            sender: raw.get_field("sender").ok().flatten()?,
            event_type,
            state_key: None,
            origin_server_ts: raw
                .get_field("origin_server_ts")
                .ok()
                .flatten()
                .unwrap_or(0),
            content: raw
                .get_field("content")
                .ok()
                .flatten()
                .unwrap_or(Value::Null),
            encryption: event_encryption(encryption_info),
        })),
        _ => None,
    }
}

/// Forwards redactions and the events of `event_types` to the sink. The
/// handler runs on the sync task; the sink only enqueues.
fn register_timeline_receiver(
    room: &Room,
    sink: Arc<dyn RoomSink>,
    event_types: Vec<String>,
) -> matrix_sdk::event_handler::EventHandlerHandle {
    let event_types = Arc::new(event_types);
    room.add_event_handler(
        move |event: Raw<AnySyncMessageLikeEvent>, encryption_info: Option<EncryptionInfo>| {
            let sink = sink.clone();
            let event_types = event_types.clone();
            async move {
                match timeline_ingest_from_raw(&event, encryption_info.as_ref(), &event_types) {
                    Some(TimelineIngest::Event(event)) => sink.on_timeline_events(vec![event]),
                    Some(TimelineIngest::Redacted { event_id }) => sink.on_redaction(event_id),
                    None => {}
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::events::AnySyncTimelineEvent;

    use super::*;

    fn wanted() -> Vec<String> {
        vec![
            "io.element.call.reaction".to_owned(),
            "m.reaction".to_owned(),
        ]
    }

    fn raw_event(json: &str) -> Raw<AnySyncTimelineEvent> {
        Raw::from_json_string(json.to_owned()).expect("valid json")
    }

    #[test]
    fn transports_are_remembered_for_an_hour_unless_there_were_none() {
        let user = "@transports:example.org";
        let now = Instant::now();
        assert_eq!(known_transports(user, now), None);
        keep_transports(user, now, &serde_json::json!([]));
        assert_eq!(known_transports(user, now), None);

        let transports = serde_json::json!([{ "type": "livekit" }]);
        keep_transports(user, now, &transports);
        assert_eq!(known_transports(user, now), Some(transports.clone()));
        assert_eq!(known_transports("@other:example.org", now), None);
        assert_eq!(known_transports(user, now + TRANSPORTS_FRESH), None);

        // A join failed.
        keep_transports(user, now, &transports);
        forget_rtc_transports();
        assert_eq!(known_transports(user, now), None);
    }

    #[test]
    fn a_server_without_delayed_sticky_events_is_told_apart_from_a_failure() {
        assert!(delayed_sticky_unsupported(
            Some("M_UNRECOGNIZED"),
            Some(404)
        ));
        assert!(delayed_sticky_unsupported(Some("M_FORBIDDEN"), Some(403)));
        assert!(delayed_sticky_unsupported(None, Some(404)));
        assert!(delayed_sticky_unsupported(None, Some(405)));

        assert!(!delayed_sticky_unsupported(
            Some("M_LIMIT_EXCEEDED"),
            Some(429)
        ));
        assert!(!delayed_sticky_unsupported(Some("M_UNKNOWN"), Some(500)));
        assert!(!delayed_sticky_unsupported(None, Some(502)));
        assert!(!delayed_sticky_unsupported(None, None));
    }

    #[test]
    fn a_refused_recipient_collection_is_permanent_and_other_failures_are_not() {
        let refused =
            matrix_sdk::Error::OlmError(Box::new(OlmError::SessionRecipientCollectionError(
                matrix_sdk_base::crypto::SessionRecipientCollectionError::SendingFromUnverifiedDevice,
            )));
        assert!(command_error(refused).is_permanent());

        assert!(!command_error(matrix_sdk::Error::InsufficientData).is_permanent());
    }

    #[test]
    fn media_keys_go_to_unverified_devices_unless_only_verified_ones_are_wanted() {
        assert_eq!(MediaKeyTrust::default(), MediaKeyTrust::AllDevices);
        assert!(matches!(
            MediaKeyTrust::AllDevices.collect_strategy(),
            CollectStrategy::ErrorOnVerifiedUserProblem
        ));
        assert!(matches!(
            MediaKeyTrust::VerifiedOnly.collect_strategy(),
            CollectStrategy::IdentityBasedStrategy
        ));
    }

    #[test]
    fn whose_media_keys_are_taken() {
        use MediaKeyTrust::{AllDevices, VerifiedOnly};
        let unverified = |level| VerificationState::Unverified(level);
        let unsigned = unverified(VerificationLevel::UnsignedDevice);

        for trust in [AllDevices, VerifiedOnly] {
            // Cross-signed devices, whether or not we verified the owner.
            assert!(key_sender_confirmed(
                trust,
                &VerificationState::Verified,
                true
            ));
            assert!(key_sender_confirmed(
                trust,
                &unverified(VerificationLevel::UnverifiedIdentity),
                false
            ));
            // Never: an identity that changed since we verified it, a device
            // we cannot attribute, a sender that does not own the device, and
            // an unsigned device of a user we verified.
            assert!(!key_sender_confirmed(
                trust,
                &unverified(VerificationLevel::VerificationViolation),
                false
            ));
            for problem in [
                DeviceLinkProblem::MissingDevice,
                DeviceLinkProblem::InsecureSource,
            ] {
                assert!(!key_sender_confirmed(
                    trust,
                    &unverified(VerificationLevel::None(problem)),
                    false
                ));
            }
            assert!(!key_sender_confirmed(
                trust,
                &unverified(VerificationLevel::MismatchedSender),
                false
            ));
            assert!(!key_sender_confirmed(trust, &unsigned, true));
        }

        // The one difference: an unsigned device of someone we did not verify.
        assert!(key_sender_confirmed(AllDevices, &unsigned, false));
        assert!(!key_sender_confirmed(VerifiedOnly, &unsigned, false));
    }

    #[test]
    fn a_device_looked_up_later_gets_the_state_the_sdk_would_have_reported() {
        assert_eq!(
            device_verification_state(true, true, true),
            VerificationState::Unverified(VerificationLevel::VerificationViolation)
        );
        assert_eq!(
            device_verification_state(true, true, false),
            VerificationState::Verified
        );
        assert_eq!(
            device_verification_state(false, true, false),
            VerificationState::Unverified(VerificationLevel::UnverifiedIdentity)
        );
        assert_eq!(
            device_verification_state(false, false, false),
            VerificationState::Unverified(VerificationLevel::UnsignedDevice)
        );
    }

    #[test]
    fn a_refusal_that_blames_recipients_leaves_the_others_their_key() {
        let alice = OwnedUserId::try_from("@alice:example.org").unwrap();
        let bob = OwnedUserId::try_from("@bob:example.org").unwrap();
        let carol = OwnedUserId::try_from("@carol:example.org").unwrap();
        let device = |id: &str| OwnedDeviceId::from(id);

        let changed =
            SessionRecipientCollectionError::VerifiedUserChangedIdentity(vec![alice.clone()]);
        let blamed = blamed_recipients(&changed).unwrap();
        assert!(is_blamed(&blamed, &alice, &device("A1")));
        assert!(is_blamed(&blamed, &alice, &device("A2")));
        assert!(!is_blamed(&blamed, &bob, &device("A1")));

        let unsigned = SessionRecipientCollectionError::VerifiedUserHasUnsignedDevice(
            [(bob.clone(), vec![device("B2")])].into_iter().collect(),
        );
        let blamed = blamed_recipients(&unsigned).unwrap();
        assert!(is_blamed(&blamed, &bob, &device("B2")));
        assert!(!is_blamed(&blamed, &bob, &device("B1")));
        assert!(!is_blamed(&blamed, &carol, &device("B2")));

        // About this device or account: no recipient is to blame.
        assert!(
            blamed_recipients(&SessionRecipientCollectionError::SendingFromUnverifiedDevice)
                .is_none()
        );
        assert!(
            blamed_recipients(&SessionRecipientCollectionError::CrossSigningNotSetup).is_none()
        );
    }

    #[test]
    fn a_reaction_event_is_read_into_the_inbound_dto() {
        let raw = raw_event(
            r#"{
                "type": "io.element.call.reaction",
                "event_id": "$reaction",
                "sender": "@bob:example.org",
                "origin_server_ts": 1234,
                "content": {
                    "m.relates_to": { "rel_type": "m.reference", "event_id": "$member" },
                    "emoji": "👏",
                    "name": "clapping"
                }
            }"#,
        );
        let Some(TimelineIngest::Event(event)) = timeline_ingest_from_raw(&raw, None, &wanted())
        else {
            panic!("a reaction must be read as an event");
        };
        assert_eq!(event.event_id, "$reaction");
        assert_eq!(event.sender, "@bob:example.org");
        assert_eq!(event.event_type, "io.element.call.reaction");
        assert_eq!(event.origin_server_ts, 1234);
        assert_eq!(event.encryption, EventEncryption::Cleartext);
        assert_eq!(event.content["emoji"], "👏");
        assert_eq!(event.content["m.relates_to"]["event_id"], "$member");
    }

    #[test]
    fn a_redaction_names_its_target_in_either_room_version_shape() {
        let pre_v11 = raw_event(
            r#"{
                "type": "m.room.redaction",
                "event_id": "$redaction",
                "sender": "@bob:example.org",
                "origin_server_ts": 6,
                "redacts": "$hand",
                "content": {}
            }"#,
        );
        assert!(matches!(
            timeline_ingest_from_raw(&pre_v11, None, &wanted()),
            Some(TimelineIngest::Redacted { event_id }) if event_id == "$hand"
        ));

        let v11 = raw_event(
            r#"{
                "type": "m.room.redaction",
                "event_id": "$redaction",
                "sender": "@bob:example.org",
                "origin_server_ts": 6,
                "content": { "redacts": "$hand" }
            }"#,
        );
        assert!(matches!(
            timeline_ingest_from_raw(&v11, None, &wanted()),
            Some(TimelineIngest::Redacted { event_id }) if event_id == "$hand"
        ));
    }

    #[test]
    fn other_message_like_events_are_not_forwarded() {
        let message = raw_event(
            r#"{
                "type": "m.room.message",
                "event_id": "$msg",
                "sender": "@bob:example.org",
                "origin_server_ts": 7,
                "content": { "msgtype": "m.text", "body": "🖐️" }
            }"#,
        );
        assert!(timeline_ingest_from_raw(&message, None, &wanted()).is_none());
    }

    #[test]
    fn an_application_that_wants_no_timeline_gets_only_redactions() {
        let hand = raw_event(
            r#"{
                "type": "m.reaction",
                "event_id": "$hand",
                "sender": "@bob:example.org",
                "origin_server_ts": 5,
                "content": {}
            }"#,
        );
        assert!(timeline_ingest_from_raw(&hand, None, &[]).is_none());
    }
}
