//! Commands and background tasks for device verification, recovery and key
//! backup. Everything here is `impl Core`; the data types live in
//! [`crate::encryption`].

use crate::verification_requests::{Requests, VerificationId};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::tasks::task::JoinHandle;
use crate::tasks::time::Instant;
use anyhow::{Context, Result, anyhow, bail};
use futures_util::{Stream, StreamExt as _, stream};
use matrix_sdk::deserialized_responses::{TimelineEvent, TimelineEventKind};
use matrix_sdk::encryption::identities::Device;
use matrix_sdk::encryption::recovery::{IdentityResetHandle, RecoveryError, RecoveryState};
use matrix_sdk::encryption::secret_storage::SecretStorageError;
use matrix_sdk::encryption::verification::{
    QrVerificationState, SasState, SasVerification, Verification, VerificationRequest,
    VerificationRequestState,
};
use matrix_sdk::encryption::{CrossSigningResetAuthType, OAuthCrossSigningResetInfo};
use matrix_sdk::ruma::DeviceId;
use matrix_sdk::ruma::api::client::uiaa::{
    AuthData, MatrixUserIdentifier, Password, UiaaInfo, UserIdentifier,
};
use matrix_sdk::ruma::events::key::verification::VerificationMethod;
use matrix_sdk::ruma::events::key::verification::request::ToDeviceKeyVerificationRequestEvent;
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent};
use matrix_sdk::{Client, Room};
use tokio::sync::Notify;
use tracing::{debug, info, warn};

use crate::encryption::{
    CrossSigningStatus, DeviceVerification, EncryptionStatus, LogoutCheck, QrImage, RecoveryStatus,
    ResetEnd, ResetStep, VerificationFlow, VerificationStage, can_receive_request, cancelled_stage,
    compact_recovery_key, describe_device, emoji_entries, format_recovery_key, is_request_fresh,
    recovery_input, withdrawn_if_unanswered,
};
use crate::events::CoreEvent;
use crate::oauth::web_url;
use crate::service::{Core, CoreFuture, challenge_password};

/// How often the status is re-read even without a change notification:
/// private cross-signing keys can arrive through to-device messages that no
/// stream reports.
const STATUS_POLL: Duration = Duration::from_secs(30);

/// Keys that a page of messages fetches from the backup at the same time.
const KEY_DOWNLOADS: usize = 6;

/// How long an identity reset waits for its approval on the account's page.
/// The SDK itself gives up after two minutes, and is then asked to go on.
const APPROVAL_TIME: Duration = Duration::from_secs(10 * 60);

/// Methods we advertise. Scanning is left out on purpose: a desktop client
/// has no camera path, so the other device must scan *our* code instead.
fn our_methods() -> Vec<VerificationMethod> {
    vec![
        VerificationMethod::SasV1,
        VerificationMethod::QrCodeShowV1,
        VerificationMethod::ReciprocateV1,
    ]
}

/// Verification requests being followed, and the signal that asks the status
/// watcher to re-read the SDK state.
#[derive(Default)]
pub(crate) struct EncryptionRuntime {
    flows: Mutex<Requests<TrackedFlow>>,
    refresh: Notify,
    reset: ResetSlot,
}

/// The identity reset that waits for its approval, if there is one.
type ResetSlot = Mutex<Option<Arc<PendingReset>>>;

struct PendingReset {
    handle: IdentityResetHandle,
    approval: OAuthCrossSigningResetInfo,
    /// The account's master key before the reset.
    before: Option<String>,
    cancelled: AtomicBool,
}

impl PendingReset {
    async fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.handle.cancel().await;
    }
}

fn pending_reset(slot: &ResetSlot) -> MutexGuard<'_, Option<Arc<PendingReset>>> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drops `pending`, unless a newer reset has taken its place.
fn forget_reset(slot: &ResetSlot, pending: &Arc<PendingReset>) {
    let mut slot = pending_reset(slot);
    if slot.as_ref().is_some_and(|kept| Arc::ptr_eq(kept, pending)) {
        *slot = None;
    }
}

struct TrackedFlow {
    request: VerificationRequest,
    task: JoinHandle<()>,
}

impl EncryptionRuntime {
    fn flows(&self) -> std::sync::MutexGuard<'_, Requests<TrackedFlow>> {
        self.flows.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Options for [`Core::setup_recovery`].
#[derive(Clone, Default)]
pub struct SetupRecovery {
    /// Lets the user unlock recovery with a passphrase as well as the key.
    pub passphrase: Option<String>,
    /// Account password, for servers that ask for it when creating the
    /// cross-signing keys. Leave empty first and retry when
    /// [`PasswordRequired`](crate::encryption::PasswordRequired) comes back.
    pub password: Option<String>,
}

impl std::fmt::Debug for SetupRecovery {
    // Keeps the passphrase and the password out of logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetupRecovery").finish_non_exhaustive()
    }
}

impl Core {
    // ---- status ---------------------------------------------------------

    /// Re-reads the encryption status and emits it if it changed.
    fn refresh_encryption(&self) {
        self.encryption_runtime().refresh.notify_one();
    }

    /// Forgets every verification flow and a waiting identity reset; called on
    /// logout.
    pub(crate) fn reset_encryption(&self) {
        for flow in self.encryption_runtime().flows().drain() {
            flow.task.abort();
        }
        let reset = pending_reset(&self.encryption_runtime().reset).take();
        if let Some(reset) = reset {
            self.spawn(async move { reset.cancel().await });
        }
        self.emit(CoreEvent::Encryption(EncryptionStatus::default()));
    }

    /// Emits [`CoreEvent::Encryption`] whenever the status changes.
    pub(crate) async fn watch_encryption(self, client: Client) {
        let encryption = client.encryption();
        let mut verification = encryption.verification_state();
        let mut recovery = Box::pin(encryption.recovery().state_stream());
        let mut backup = Box::pin(encryption.backups().state_stream());
        let mut own_devices = Box::pin(own_device_changes(&client).await);
        let mut last = None;
        loop {
            let status = status_snapshot(&client).await;
            if last != Some(status) {
                last = Some(status);
                self.emit(CoreEvent::Encryption(status));
            }
            tokio::select! {
                update = verification.next() => if update.is_none() { break },
                update = recovery.next() => if update.is_none() { break },
                update = backup.next() => if update.is_none() { break },
                Some(()) = own_devices.next() => self.emit(CoreEvent::OwnDevicesChanged),
                () = self.encryption_runtime().refresh.notified() => {},
                () = crate::tasks::time::sleep(STATUS_POLL) => {},
            }
        }
    }

    /// Whether signing out now would lose access to the encrypted history.
    pub fn logout_check(&self) -> CoreFuture<LogoutCheck> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let recovery = client.encryption().recovery();
            let recovery_enabled = recovery.state() == RecoveryState::Enabled;
            let last_session = if recovery_enabled {
                false
            } else {
                // If the server cannot be asked, assume the worst: a spurious
                // warning costs a click, a missed one costs the history.
                recovery.is_last_device().await.unwrap_or_else(|err| {
                    warn!("could not count the account's sessions: {err:#}");
                    true
                })
            };
            Ok(LogoutCheck {
                last_session,
                recovery_enabled,
            })
        })
    }

    // ---- verification ---------------------------------------------------

    /// Fetch current device keys and identity from the server. A session
    /// may have been signed since the login prompt was skipped.
    pub fn refresh_verification_devices(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = client.user_id().context("not logged in")?;
            client
                .encryption()
                .request_user_identity(user)
                .await
                .map_err(crate::tasks::error)?;
            core.refresh_encryption();
            Ok(())
        })
    }

    /// Asks this account's other sessions to verify this one. When none of
    /// them is signed by the account's identity, matrix-sdk would send the
    /// request nowhere, so it goes to every session that can answer.
    pub fn request_own_verification(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user_id = client.user_id().context("not logged in")?.to_owned();
            let encryption = client.encryption();
            let identity = encryption
                .request_user_identity(&user_id)
                .await
                .map_err(crate::tasks::error)?;
            core.refresh_encryption();
            let identity = identity.context(diddy_i18n::t!(
                "This account has no cross-signing identity yet. Set up recovery first."
            ))?;
            if encryption
                .has_devices_to_verify_against()
                .await
                .map_err(crate::tasks::error)?
            {
                let request = identity
                    .request_verification_with_methods(our_methods())
                    .await
                    .map_err(crate::tasks::error)?;
                core.track_request(request);
                return Ok(());
            }
            let devices = requestable_devices(&client).await?;
            if devices.is_empty() {
                bail!(diddy_i18n::t!(
                    "No other session of your account was found. Use your recovery key, or set \
                     up recovery if you have none."
                ));
            }
            let mut requests = Vec::new();
            for device in devices {
                match device
                    .request_verification_with_methods(our_methods())
                    .await
                {
                    Ok(request) => requests.push(request),
                    Err(err) => warn!(
                        device = device.device_id().as_str(),
                        "could not send a verification request: {err:#}"
                    ),
                }
            }
            if requests.is_empty() {
                bail!(diddy_i18n::t!(
                    "The request could not be sent to your other sessions. Try again."
                ));
            }
            for request in &requests {
                core.track_request(request.clone());
            }
            if requests.len() > 1 {
                core.spawn(core.clone().withdraw_siblings(requests));
            }
            Ok(())
        })
    }

    /// One request went to several sessions as separate flows. Once one of
    /// them answers, withdraw the rest so they stop asking.
    async fn withdraw_siblings(self, requests: Vec<VerificationRequest>) {
        let mut changes =
            futures_util::stream::select_all(requests.iter().enumerate().map(
                |(index, request)| Box::pin(request.changes().map(move |state| (index, state))),
            ));
        while let Some((answered, state)) = changes.next().await {
            if !matches!(
                state,
                VerificationRequestState::Ready { .. }
                    | VerificationRequestState::Transitioned { .. }
                    | VerificationRequestState::Done
            ) {
                continue;
            }
            for (index, request) in requests.iter().enumerate() {
                if index != answered
                    && !request.is_done()
                    && !request.is_cancelled()
                    && let Err(err) = request.cancel().await
                {
                    debug!("could not withdraw a sibling request: {err:#}");
                }
            }
            return;
        }
    }

    /// From a trusted session, invite a specific unsigned session. An
    /// identity-wide request would skip exactly this device.
    pub fn request_device_verification(&self, device_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = client.user_id().context("not logged in")?;
            let target = <&DeviceId>::from(device_id.as_str());
            let encryption = client.encryption();
            encryption
                .request_user_identity(user)
                .await
                .map_err(crate::tasks::error)?;
            let status = status_snapshot(&client).await;
            if !status.can_verify_another_device() {
                bail!(diddy_i18n::t!(
                    "Verify this session and unlock its signing keys first."
                ));
            }
            let device = encryption
                .get_device(user, target)
                .await?
                .context(diddy_i18n::t!(
                    "This device has no encryption keys. Open Diddy on it and refresh."
                ))?;
            if !device_can_receive_request(&client, &device) {
                bail!(diddy_i18n::t!(
                    "This device cannot receive verification requests."
                ));
            }
            let request = device
                .request_verification_with_methods(our_methods())
                .await
                .map_err(crate::tasks::error)?;
            core.track_request(request);
            Ok(())
        })
    }

    /// Accepts an incoming request.
    pub fn accept_verification(&self, flow_id: VerificationId) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let request = core.tracked_request(&flow_id)?;
            request
                .accept_with_methods(our_methods())
                .await
                .map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Switches a ready request to emoji comparison.
    pub fn start_emoji_verification(&self, flow_id: VerificationId) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let request = core.tracked_request(&flow_id)?;
            request
                .start_sas()
                .await
                .map_err(crate::tasks::error)?
                .context(diddy_i18n::t!(
                    "Emoji verification is not available for this request."
                ))?;
            Ok(())
        })
    }

    /// The emojis match, or the other side's QR scan was acknowledged.
    pub fn confirm_verification(&self, flow_id: VerificationId) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            match core.live_verification(&flow_id).await? {
                Verification::SasV1(sas) => sas.confirm().await.map_err(crate::tasks::error)?,
                Verification::QrV1(qr) => qr.confirm().await.map_err(crate::tasks::error)?,
                _ => bail!("nothing to confirm"),
            }
            Ok(())
        })
    }

    /// The emojis do not match: aborts the flow and warns the other side.
    pub fn emoji_mismatch(&self, flow_id: VerificationId) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            match core.live_verification(&flow_id).await? {
                Verification::SasV1(sas) => sas.mismatch().await.map_err(crate::tasks::error)?,
                _ => bail!("not an emoji verification"),
            }
            Ok(())
        })
    }

    /// Declines or aborts a flow.
    pub fn cancel_verification(&self, flow_id: VerificationId) -> CoreFuture<()> {
        // The dialog dismisses this request immediately after starting cancellation.
        let request = self.tracked_request(&flow_id);
        self.run(async move {
            request?.cancel().await.map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Stops following a flow after the UI closed its dialog.
    pub fn dismiss_verification(&self, flow_id: VerificationId) {
        if let Some(flow) = self.encryption_runtime().flows().remove(&flow_id) {
            flow.task.abort();
        }
    }

    fn tracked_request(&self, flow_id: &VerificationId) -> Result<VerificationRequest> {
        self.encryption_runtime()
            .flows()
            .get(flow_id)
            .map(|flow| flow.request.clone())
            .context("this verification is no longer active")
    }

    async fn live_verification(&self, flow_id: &VerificationId) -> Result<Verification> {
        let request = self.tracked_request(flow_id)?;
        let client = self.client().await?;
        client
            .encryption()
            .get_verification(request.other_user_id(), &flow_id.flow_id)
            .await
            .context("the verification has not started yet")
    }

    /// Listens for requests from the account's other sessions and other users.
    pub(crate) fn register_verification_handlers(&self, client: &Client) {
        // Weak: the client stores its handlers (see `WeakCore`).
        let core = self.downgrade();
        client.add_event_handler(
            move |event: ToDeviceKeyVerificationRequestEvent, client: Client| {
                let core = core.clone();
                async move {
                    let Some(core) = core.upgrade() else {
                        return;
                    };
                    let sent = u64::from(event.content.timestamp.get());
                    if !is_request_fresh(sent, now_ms()) {
                        return;
                    }
                    let request = client
                        .encryption()
                        .get_verification_request(&event.sender, &event.content.transaction_id)
                        .await;
                    if let Some(request) = request {
                        core.track_incoming(request);
                    }
                }
            },
        );

        let core = self.downgrade();
        client.add_event_handler(move |event: OriginalSyncRoomMessageEvent, client: Client| {
            let core = core.clone();
            async move {
                let Some(core) = core.upgrade() else {
                    return;
                };
                if !matches!(event.content.msgtype, MessageType::VerificationRequest(_)) {
                    return;
                }
                if !is_request_fresh(u64::from(event.origin_server_ts.get()), now_ms()) {
                    return;
                }
                let request = client
                    .encryption()
                    .get_verification_request(&event.sender, event.event_id.as_str())
                    .await;
                if let Some(request) = request {
                    core.track_incoming(request);
                }
            }
        });
    }

    /// Requests that are already answered elsewhere, finished or started by
    /// us are not worth interrupting the user for.
    fn track_incoming(&self, request: VerificationRequest) {
        if request.is_done() || request.is_cancelled() || request.is_passive() {
            debug!(flow_id = request.flow_id(), "ignoring a settled request");
            return;
        }
        self.track_request(request);
    }

    fn track_request(&self, request: VerificationRequest) {
        self.encryption_runtime().flows().track(
            request.other_user_id().as_str(),
            request.flow_id(),
            |id| {
                let task = self.spawn(self.clone().run_flow(request.clone(), id));
                TrackedFlow {
                    request: request.clone(),
                    task,
                }
            },
        );
    }

    /// Follows one request through its states and emits them.
    async fn run_flow(self, request: VerificationRequest, id: VerificationId) {
        // Abort any child SAS/QR task even if `run_flow` itself is aborted.
        struct ChildTask(Option<JoinHandle<()>>);
        impl Drop for ChildTask {
            fn drop(&mut self) {
                if let Some(child) = self.0.take() {
                    child.abort();
                }
            }
        }
        let verified = self.client().await.is_ok_and(|client| {
            let state = client.encryption().verification_state().get();
            DeviceVerification::from(state) == DeviceVerification::Verified
        });
        let mut meta = FlowMeta::new(&request, id, !verified);
        let mut child = ChildTask(None);
        let mut qr_tried = false;
        let mut changes = Box::pin(request.changes());
        // The stream may not replay the current state, so start from it.
        let mut next = Some(request.state());
        loop {
            let state = match next.take() {
                Some(state) => state,
                None => match changes.next().await {
                    Some(state) => state,
                    None => break,
                },
            };
            if self
                .handle_request_state(&request, &mut meta, state, &mut child.0, &mut qr_tried)
                .await
            {
                break;
            }
        }
        // Finished, cancelled or timed-out flows no longer need to be tracked.
        self.encryption_runtime().flows().remove(&meta.id);
    }

    /// Returns `true` once the flow is over.
    async fn handle_request_state(
        &self,
        request: &VerificationRequest,
        meta: &mut FlowMeta,
        state: VerificationRequestState,
        child: &mut Option<JoinHandle<()>>,
        qr_tried: &mut bool,
    ) -> bool {
        match state {
            VerificationRequestState::Created { .. } => {
                self.emit_flow(meta, VerificationStage::Requested)
            }
            VerificationRequestState::Requested {
                other_device_data, ..
            } => {
                meta.other_device = Some(describe_device(
                    other_device_data.display_name(),
                    other_device_data.device_id().as_str(),
                ));
                meta.unanswered = true;
                self.emit_flow(meta, VerificationStage::Incoming);
            }
            VerificationRequestState::Ready {
                their_methods,
                our_methods,
                other_device_data,
            } => {
                meta.unanswered = false;
                meta.other_device = Some(describe_device(
                    other_device_data.display_name(),
                    other_device_data.device_id().as_str(),
                ));
                meta.emoji_available = their_methods.contains(&VerificationMethod::SasV1)
                    && our_methods.contains(&VerificationMethod::SasV1);
                let can_show_qr = their_methods.contains(&VerificationMethod::QrCodeScanV1)
                    && our_methods.contains(&VerificationMethod::QrCodeShowV1);
                // Generating the code moves the request into a QR flow, which
                // arrives as the next state and is reported by `run_qr`.
                let generated = can_show_qr && !*qr_tried && {
                    *qr_tried = true;
                    match request.generate_qr_code().await {
                        Ok(qr) => qr.is_some(),
                        Err(err) => {
                            warn!("could not create a QR code: {err:#}");
                            false
                        }
                    }
                };
                if !generated {
                    self.emit_flow(
                        meta,
                        VerificationStage::Ready {
                            qr: None,
                            emoji_available: meta.emoji_available,
                        },
                    );
                }
            }
            VerificationRequestState::Transitioned { verification } => {
                if let Some(old) = child.take() {
                    old.abort();
                }
                *child = match verification {
                    Verification::SasV1(sas) => {
                        Some(self.spawn(self.clone().run_sas(meta.clone(), sas)))
                    }
                    Verification::QrV1(qr) => {
                        Some(self.spawn(self.clone().run_qr(meta.clone(), qr)))
                    }
                    _ => None,
                };
            }
            VerificationRequestState::Done => {
                self.emit_flow(meta, VerificationStage::Done);
                self.refresh_encryption();
                return true;
            }
            VerificationRequestState::Cancelled(info) => {
                let stage = withdrawn_if_unanswered(
                    cancelled_stage(&info),
                    meta.is_self_verification,
                    meta.unanswered,
                );
                self.emit_flow(meta, stage);
                return true;
            }
        }
        false
    }

    async fn run_sas(self, meta: FlowMeta, sas: SasVerification) {
        follow_sas(sas, |stage| {
            let finished = stage.is_finished();
            self.emit_flow(&meta, stage);
            if finished {
                self.refresh_encryption();
            }
        })
        .await;
    }

    async fn run_qr(
        self,
        meta: FlowMeta,
        qr: matrix_sdk::encryption::verification::QrVerification,
    ) {
        let mut changes = Box::pin(qr.changes());
        let mut next = Some(qr.state());
        loop {
            let state = match next.take() {
                Some(state) => state,
                None => match changes.next().await {
                    Some(state) => state,
                    None => break,
                },
            };
            let stage = match state {
                QrVerificationState::Started => VerificationStage::Ready {
                    qr: qr.to_qr_code().ok().and_then(|code| {
                        QrImage::from_modules(
                            code.width(),
                            code.to_colors()
                                .into_iter()
                                .map(|color| color.select(true, false))
                                .collect(),
                        )
                    }),
                    emoji_available: meta.emoji_available,
                },
                QrVerificationState::Scanned => VerificationStage::QrScanned,
                QrVerificationState::Confirmed | QrVerificationState::Reciprocated => {
                    VerificationStage::Confirming
                }
                QrVerificationState::Done { .. } => VerificationStage::Done,
                QrVerificationState::Cancelled(info) => cancelled_stage(&info),
            };
            let finished = stage.is_finished();
            self.emit_flow(&meta, stage);
            if finished {
                self.refresh_encryption();
                break;
            }
        }
    }

    fn emit_flow(&self, meta: &FlowMeta, stage: VerificationStage) {
        self.emit(CoreEvent::Verification(VerificationFlow {
            id: meta.id.clone(),
            other_device: meta.other_device.clone(),
            is_self_verification: meta.is_self_verification,
            for_this_session: meta.for_this_session,
            we_started: meta.we_started,
            stage,
        }));
    }

    // ---- recovery -------------------------------------------------------

    /// Creates the recovery key (and the cross-signing identity and key backup
    /// if the account has none). Resolves to the key, formatted for display;
    /// it is shown once and never stored.
    pub fn setup_recovery(&self, options: SetupRecovery) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            ensure_cross_signing(&client, options.password).await?;
            let status = status_snapshot(&client).await;
            if !status.cross_signing.is_complete() {
                bail!(diddy_i18n::t!(
                    "This session does not have the account's cross-signing keys. Verify it with \
                     another session or enter the recovery key first."
                ));
            }
            let recovery = client.encryption().recovery();
            let enable = recovery.enable();
            let key = match options.passphrase.as_deref().filter(|p| !p.is_empty()) {
                Some(passphrase) => enable.with_passphrase(passphrase).await,
                None => enable.await,
            }
            .map_err(recovery_error)?;
            core.refresh_encryption();
            Ok(format_recovery_key(&key))
        })
    }

    /// Unlocks secret storage with a recovery key or passphrase. This imports
    /// the cross-signing keys, which verifies this session, and the backup
    /// key, which starts downloading the room keys.
    pub fn recover(&self, key_or_passphrase: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let input = recovery_input(&key_or_passphrase);
            if input.is_empty() {
                bail!(diddy_i18n::t!("Enter your recovery key or passphrase."));
            }
            let client = core.client().await?;
            let recovery = client.encryption().recovery();
            if let Err(err) = recovery.recover(&input).await {
                if !is_wrong_recovery_key(&err) {
                    return Err(recover_error(err));
                }
                let Some(key) = compact_recovery_key(&input) else {
                    return Err(recover_error(err));
                };
                recovery.recover(&key).await.map_err(recover_error)?;
            }
            core.refresh_encryption();
            Ok(())
        })
    }

    /// Replaces the recovery key. The old one stops working. Resolves to the
    /// new key.
    pub fn change_recovery_key(&self, passphrase: Option<String>) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let recovery = client.encryption().recovery();
            let reset = recovery.reset_key();
            let key = match passphrase.as_deref().filter(|p| !p.is_empty()) {
                Some(passphrase) => reset.with_passphrase(passphrase).await,
                None => reset.await,
            }
            .map_err(recovery_error)?;
            core.refresh_encryption();
            Ok(format_recovery_key(&key))
        })
    }

    /// Deletes secret storage and the key backup. Sessions that lose their
    /// keys cannot be restored from the server afterwards.
    pub fn disable_recovery(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            client
                .encryption()
                .recovery()
                .disable()
                .await
                .map_err(recovery_error)?;
            core.refresh_encryption();
            Ok(())
        })
    }

    /// For a lost recovery key: creates a new cross-signing identity, which
    /// leaves every other session unverified, and deletes the old backup. An
    /// account that signs in through an OAuth issuer has to approve it there
    /// first, which [`Core::finish_identity_reset`] then waits for.
    pub fn begin_identity_reset(&self, password: Option<String>) -> CoreFuture<ResetStep> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let step = begin_reset(&client, password, &core.encryption_runtime().reset).await?;
            core.refresh_encryption();
            Ok(step)
        })
    }

    /// Waits for the approval of the reset that
    /// [`Core::begin_identity_reset`] started, and resets then.
    pub fn finish_identity_reset(&self) -> CoreFuture<ResetEnd> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let slot = &core.encryption_runtime().reset;
            let end = finish_reset(&client, slot, APPROVAL_TIME).await;
            core.refresh_encryption();
            end
        })
    }

    /// Takes back a reset that waits for its approval. What became of it is
    /// for [`Core::finish_identity_reset`] to say: the server may have
    /// accepted it in the meantime.
    pub fn cancel_identity_reset(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let pending = pending_reset(&core.encryption_runtime().reset).clone();
            if let Some(pending) = pending {
                pending.cancel().await;
            }
            Ok(())
        })
    }
}

/// [`Core::begin_identity_reset`]. A reset that waited before is cancelled.
async fn begin_reset(
    client: &Client,
    password: Option<String>,
    slot: &ResetSlot,
) -> Result<ResetStep> {
    let previous = pending_reset(slot).take();
    if let Some(previous) = previous {
        previous.cancel().await;
    }
    let before = own_master_key(client).await?;
    let Some(handle) = client
        .encryption()
        .recovery()
        .reset_identity()
        .await
        .map_err(recovery_error)?
    else {
        return Ok(ResetStep::Done);
    };
    match handle.auth_type().clone() {
        CrossSigningResetAuthType::Uiaa(info) => {
            let password = match challenge_password(info.auth_info(), password) {
                Ok(password) => password,
                Err(err) => {
                    handle.cancel().await;
                    return Err(err);
                }
            };
            let auth = password_auth(client, info.session().to_owned(), password)?;
            handle.reset(auth).await.map_err(uiaa_failure)?;
            Ok(ResetStep::Done)
        }
        CrossSigningResetAuthType::OAuth(approval) => {
            let Some(url) = web_url(&approval.approval_url) else {
                handle.cancel().await;
                bail!(diddy_i18n::t!(
                    "Your server sent an address for the approval that is not a web page."
                ));
            };
            *pending_reset(slot) = Some(Arc::new(PendingReset {
                handle,
                approval,
                before,
                cancelled: AtomicBool::new(false),
            }));
            Ok(ResetStep::Approve { url })
        }
    }
}

/// [`Core::finish_identity_reset`], giving up after `limit`. The pending reset
/// stays only where asking again can still go through with it.
async fn finish_reset(client: &Client, slot: &ResetSlot, limit: Duration) -> Result<ResetEnd> {
    let pending = pending_reset(slot).clone().context(diddy_i18n::t!(
        "This reset is no longer under way. Start it again."
    ))?;
    let deadline = Instant::now() + limit;
    let result = loop {
        match pending.handle.reset(pending.approval.as_auth_data()).await {
            Err(RecoveryError::Sdk(matrix_sdk::Error::Timeout))
                if Instant::now() < deadline && !pending.cancelled.load(Ordering::Relaxed) => {}
            result => break result,
        }
    };
    // The SDK answers a cancelled reset like a finished one, and a cancel can
    // come while the server accepts the upload: only the key says what
    // happened.
    let new = has_new_identity(client, pending.before.as_deref()).await?;
    let err = match result {
        Ok(()) => {
            forget_reset(slot, &pending);
            return Ok(if new {
                ResetEnd::Reset
            } else {
                ResetEnd::Cancelled
            });
        }
        Err(err) => err,
    };
    if new {
        // The upload went through and what follows it did not. This handle is
        // used up; asked again it would call the reset done and leave the old
        // backup in place.
        forget_reset(slot, &pending);
        bail!(diddy_i18n::t!(
            "The reset did not finish: {{error}}. Reset your identity again.",
            error = format!("{:#}", recovery_error(err))
        ));
    }
    if pending.cancelled.load(Ordering::Relaxed) {
        forget_reset(slot, &pending);
        return Ok(ResetEnd::Cancelled);
    }
    if matches!(err, RecoveryError::Sdk(matrix_sdk::Error::Timeout)) {
        forget_reset(slot, &pending);
        bail!(diddy_i18n::t!("Nobody approved the reset in time."));
    }
    Ok(ResetEnd::Interrupted(format!("{:#}", recovery_error(err))))
}

/// The account's own master key, which is public, as this session knows it.
async fn own_master_key(client: &Client) -> Result<Option<String>> {
    let user = client.user_id().context("not logged in")?;
    let identity = client
        .encryption()
        .get_user_identity(user)
        .await
        .map_err(crate::tasks::error)?;
    Ok(identity
        .and_then(|identity| identity.master_key().get_first_key())
        .map(|key| key.to_base64()))
}

/// Whether the account has an identity that this session made since its
/// master key was `before`: the key is another one and the private keys are
/// here, which they are not if another session reset it meanwhile.
async fn has_new_identity(client: &Client, before: Option<&str>) -> Result<bool> {
    if own_master_key(client).await?.as_deref() == before {
        return Ok(false);
    }
    Ok(client
        .encryption()
        .cross_signing_status()
        .await
        .is_some_and(|keys| keys.has_master && keys.has_self_signing && keys.has_user_signing))
}

/// The session whose key a locked event needs.
fn locked_session(event: &TimelineEvent) -> Option<&str> {
    match &event.kind {
        TimelineEventKind::UnableToDecrypt { utd_info, .. } => utd_info.session_id.as_deref(),
        _ => None,
    }
}

/// Of these `sessions` each that is not in `asked` yet, once and in order.
/// They are in there from then on.
fn not_asked_yet<'a>(
    sessions: impl Iterator<Item = &'a str>,
    asked: &mut HashSet<String>,
) -> Vec<String> {
    sessions
        .filter(|session| asked.insert((*session).to_owned()))
        .map(str::to_owned)
        .collect()
}

/// `event`, decrypted if it was locked and its key is here by now.
async fn read_again(room: &Room, event: TimelineEvent) -> TimelineEvent {
    if locked_session(&event).is_none() {
        return event;
    }
    let raw = event.raw().cast_ref_unchecked();
    let read = room.decrypt_event(raw, None).await;
    match read {
        Ok(read) if !read.kind.is_utd() => read,
        _ => event,
    }
}

/// `event`, decrypted with its key from the backup if it was locked. For what
/// reads a message once and hears of no later change: the SDK asks for the key
/// too, but hands out the locked message before it has it.
pub(crate) async fn with_backed_up_key(room: &Room, event: TimelineEvent) -> TimelineEvent {
    // Another message may have brought the key meanwhile.
    let event = read_again(room, event).await;
    let Some(session) = locked_session(&event).map(str::to_owned) else {
        return event;
    };
    let backups = room.client().encryption().backups();
    match backups.download_room_key(room.room_id(), &session).await {
        Ok(true) => read_again(room, event).await,
        _ => event,
    }
}

/// [`with_backed_up_key`] for a page of the room's messages, in the same
/// order. Their keys are fetched together, as one after another each costs a
/// round trip. `asked` holds the sessions the backup was asked about, for the
/// next page: it is asked once about each.
pub(crate) async fn with_backed_up_keys(
    room: &Room,
    events: Vec<TimelineEvent>,
    asked: &mut HashSet<String>,
) -> Vec<TimelineEvent> {
    let sessions = not_asked_yet(events.iter().filter_map(locked_session), asked);
    let backups = room.client().encryption().backups();
    stream::iter(sessions)
        .for_each_concurrent(KEY_DOWNLOADS, |session| {
            let backups = &backups;
            async move {
                if let Err(err) = backups.download_room_key(room.room_id(), &session).await {
                    debug!("no key from the backup: {err:#}");
                }
            }
        })
        .await;
    let mut read = Vec::with_capacity(events.len());
    for event in events {
        read.push(read_again(room, event).await);
    }
    read
}

/// Follows an emoji comparison and reports each stage until it is over.
async fn follow_sas(sas: SasVerification, mut report: impl FnMut(VerificationStage)) {
    let mut changes = Box::pin(sas.changes());
    let mut next = Some(sas.state());
    let mut accepted = false;
    loop {
        let state = match next.take() {
            Some(state) => state,
            None => match changes.next().await {
                Some(state) => state,
                None => break,
            },
        };
        let stage = match state {
            SasState::Created { .. } | SasState::Accepted { .. } => VerificationStage::EmojiWaiting,
            SasState::Started { .. } => {
                // Only a start the other side sent ends up here (ours is `Created`), and it
                // needs our accept before keys get exchanged. `sas.we_started()` is about
                // who sent the request, not this start.
                if !accepted {
                    accepted = true;
                    info!("accepting the emoji comparison the other session started");
                    if let Err(err) = sas.accept().await {
                        warn!("could not accept the emoji verification: {err:#}");
                    }
                }
                VerificationStage::EmojiWaiting
            }
            SasState::KeysExchanged { decimals, .. } => VerificationStage::Emoji {
                emojis: sas
                    .emoji()
                    .map(|emojis| emoji_entries(&emojis))
                    .unwrap_or_default(),
                decimals,
            },
            SasState::Confirmed => VerificationStage::Confirming,
            SasState::Done { .. } => VerificationStage::Done,
            SasState::Cancelled(info) => {
                info!(
                    code = info.cancel_code().as_str(),
                    by_us = info.cancelled_by_us(),
                    "emoji verification cancelled"
                );
                cancelled_stage(&info)
            }
        };
        let finished = stage.is_finished();
        report(stage);
        if finished {
            break;
        }
    }
}

/// What a flow looks like independent of its stage.
#[derive(Clone)]
struct FlowMeta {
    id: VerificationId,
    other_device: Option<String>,
    is_self_verification: bool,
    for_this_session: bool,
    we_started: bool,
    emoji_available: bool,
    /// Asked by the other side and not accepted yet.
    unanswered: bool,
}

impl FlowMeta {
    fn new(
        request: &VerificationRequest,
        id: VerificationId,
        this_session_unverified: bool,
    ) -> Self {
        Self {
            id,
            other_device: None,
            is_self_verification: request.is_self_verification(),
            for_this_session: request.is_self_verification() && this_session_unverified,
            we_started: request.we_started(),
            emoji_available: false,
            unanswered: false,
        }
    }
}

use crate::retention::now_ms;

fn device_can_receive_request(client: &Client, device: &Device) -> bool {
    can_receive_request(
        Some(device.device_id()) == client.device_id(),
        device.is_blacklisted(),
        device.is_dehydrated(),
        device.curve25519_key().is_some(),
    )
}

/// The other sessions of this account that can be sent a verification request.
async fn requestable_devices(client: &Client) -> Result<Vec<Device>> {
    let user = client.user_id().context("not logged in")?;
    let devices = client
        .encryption()
        .get_user_devices(user)
        .await
        .map_err(crate::tasks::error)?;
    Ok(devices
        .devices()
        .filter(|device| device_can_receive_request(client, device))
        .collect())
}

/// Whenever a device of the user is new or changes. The SDK tells nothing of
/// one that is gone.
async fn own_device_changes(client: &Client) -> impl Stream<Item = ()> + use<> {
    let own = client.user_id().map(ToOwned::to_owned);
    futures_util::stream::iter(client.encryption().devices_stream().await.ok())
        .flatten()
        .filter_map(move |update| {
            let concerns = own.as_ref().is_some_and(|own| {
                update.new.contains_key(own) || update.changed.contains_key(own)
            });
            std::future::ready(concerns.then_some(()))
        })
}

async fn status_snapshot(client: &Client) -> EncryptionStatus {
    let encryption = client.encryption();
    let device = DeviceVerification::from(encryption.verification_state().get());
    let cross_signing = encryption
        .cross_signing_status()
        .await
        .map(|status| CrossSigningStatus {
            has_master: status.has_master,
            has_self_signing: status.has_self_signing,
            has_user_signing: status.has_user_signing,
        })
        .unwrap_or_default();
    // Only worth a lookup (and a first key query) while the answer matters.
    let other_sessions = device == DeviceVerification::Unverified
        && encryption
            .has_devices_to_verify_against()
            .await
            .unwrap_or(false);
    // A verified session needs the count for the rail, an unverified one
    // needs to know whom it can ask for verification.
    let mut other_unverified = 0;
    let mut requestable_sessions = 0;
    if let Some(user) = client.user_id()
        && let Ok(devices) = encryption.get_user_devices(user).await
    {
        for other in devices.devices() {
            if Some(other.device_id()) == client.device_id() || other.is_dehydrated() {
                continue;
            }
            if !other.is_cross_signed_by_owner() {
                other_unverified += 1;
            }
            if device == DeviceVerification::Unverified
                && device_can_receive_request(client, &other)
            {
                requestable_sessions += 1;
            }
        }
    }
    let has_identity = match client.user_id() {
        Some(user_id) => matches!(encryption.get_user_identity(user_id).await, Ok(Some(_))),
        None => false,
    };
    EncryptionStatus {
        device,
        cross_signing,
        recovery: RecoveryStatus::from(encryption.recovery().state()),
        backup: encryption.backups().state().into(),
        has_identity,
        other_sessions,
        other_unverified,
        requestable_sessions,
    }
}

/// Creates the cross-signing identity if the account has none. The server may
/// ask for the account password; without one this fails with
/// [`PasswordRequired`](crate::encryption::PasswordRequired).
async fn ensure_cross_signing(client: &Client, password: Option<String>) -> Result<()> {
    let encryption = client.encryption();
    let err = match encryption.bootstrap_cross_signing_if_needed(None).await {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    let Some(info) = err.as_uiaa_response() else {
        return Err(crate::tasks::error(err));
    };
    let password = challenge_password(info, password)?;
    let auth = password_auth(client, info.session.clone().unwrap_or_default(), password)?;
    encryption
        .bootstrap_cross_signing(Some(auth))
        .await
        .map_err(uiaa_failure)
}

fn password_auth(client: &Client, session: String, password: String) -> Result<AuthData> {
    let user_id = client.user_id().context("not logged in")?;
    let identifier = UserIdentifier::Matrix(MatrixUserIdentifier::new(user_id.to_string()));
    let mut auth = Password::new(identifier, password);
    auth.session = Some(session).filter(|session| !session.is_empty());
    Ok(AuthData::Password(auth))
}

/// A wrong password comes back as a fresh UIAA challenge with an error in it.
fn uiaa_failure(err: impl Into<RecoveryError>) -> anyhow::Error {
    let err = err.into();
    let sdk_error = match &err {
        RecoveryError::Sdk(sdk) => Some(sdk),
        _ => None,
    };
    let info: Option<&UiaaInfo> = sdk_error.and_then(|err| err.as_uiaa_response());
    match info.and_then(|info| info.auth_error.as_ref()) {
        Some(body) => anyhow!(diddy_i18n::t!(
            "The server did not accept the password: {{reason}}",
            reason = body.message
        )),
        None => crate::tasks::error(err),
    }
}

/// The message for a recovery key or passphrase that does not unlock secret
/// storage.
const WRONG_RECOVERY_KEY: &str = diddy_i18n::t_mark!("That recovery key doesn't look right.");

/// Maps a failed recovery to what the user sees. A key or passphrase that does
/// not decode or fails the MAC check gets a short message; the SDK detail goes
/// to the log only.
fn recover_error(err: RecoveryError) -> anyhow::Error {
    if is_wrong_recovery_key(&err) {
        warn!(error = %err, "recovery key or passphrase rejected");
        return anyhow!(diddy_i18n::text(WRONG_RECOVERY_KEY));
    }
    recovery_error(err).context(diddy_i18n::t!(
        "That recovery key or passphrase did not work"
    ))
}

fn is_wrong_recovery_key(err: &RecoveryError) -> bool {
    matches!(
        err,
        RecoveryError::SecretStorage(SecretStorageError::SecretStorageKey(_))
    )
}

fn recovery_error(err: RecoveryError) -> anyhow::Error {
    match err {
        RecoveryError::BackupExistsOnServer => anyhow!(diddy_i18n::t!(
            "This account already has a key backup that this session cannot use. Verify this \
             session with another session, enter the recovery key, or reset the identity."
        )),
        other => crate::tasks::error(other),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use matrix_sdk::ruma::{DeviceId, device_id, user_id};
    use matrix_sdk::test_utils::mocks::{MatrixMockServer, encryption::PendingToDeviceMessages};
    use matrix_sdk::test_utils::wiremock::matchers::{method, path_regex};
    use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};
    use serde_json::json;

    use super::*;
    use crate::encryption::PasswordRequired;

    #[test]
    fn unsupported_cross_signing_flows_never_prompt_or_accept_a_password() {
        use matrix_sdk::ruma::api::client::uiaa::{AuthFlow, AuthType};

        for flows in [
            vec![],
            vec![AuthFlow::new(vec![AuthType::Sso])],
            vec![AuthFlow::new(vec![
                AuthType::Password,
                AuthType::EmailIdentity,
            ])],
        ] {
            let info = UiaaInfo::new(flows);
            for password in [None, Some(String::new()), Some("secret".into())] {
                let err = challenge_password(&info, password).unwrap_err();
                assert!(!err.is::<PasswordRequired>());
            }
        }
    }

    #[test]
    fn password_only_alternative_allows_cross_signing() {
        use matrix_sdk::ruma::api::client::uiaa::{AuthFlow, AuthType};

        let password_flow = || AuthFlow::new(vec![AuthType::Password]);
        for flows in [
            vec![password_flow()],
            vec![AuthFlow::new(vec![AuthType::Sso]), password_flow()],
        ] {
            let info = UiaaInfo::new(flows);
            for password in [None, Some(String::new())] {
                assert!(
                    challenge_password(&info, password)
                        .unwrap_err()
                        .is::<PasswordRequired>()
                );
            }
            assert_eq!(
                challenge_password(&info, Some("secret".into())).unwrap(),
                "secret"
            );
        }
    }

    #[test]
    fn the_backup_is_asked_once_about_each_session() {
        let mut asked = HashSet::new();
        let page = ["b", "a", "b", "c", "a"];
        assert_eq!(not_asked_yet(page.into_iter(), &mut asked), ["b", "a", "c"]);
        // The next page, with a session that goes on from the one before.
        assert_eq!(not_asked_yet(["c", "d"].into_iter(), &mut asked), ["d"]);
        assert!(not_asked_yet(page.into_iter(), &mut asked).is_empty());
    }

    /// Hands the to-device messages waiting for `recipient` to its sync, once each.
    async fn deliver(
        server: &MatrixMockServer,
        queue: &Mutex<PendingToDeviceMessages>,
        recipient: &Client,
    ) {
        let messages = queue
            .lock()
            .unwrap()
            .get_mut(recipient.user_id().unwrap())
            .and_then(|devices| devices.remove(recipient.device_id().unwrap()))
            .unwrap_or_default();
        for message in messages {
            server
                .mock_sync()
                .ok_and_run(recipient, |sync| {
                    sync.add_to_device_event(message.deserialize_as().unwrap());
                })
                .await;
        }
    }

    /// "Verify this session": Diddy sends the request, the phone starts the emoji comparison.
    #[tokio::test]
    async fn a_comparison_the_other_session_starts_reaches_the_emojis() {
        let server = MatrixMockServer::new().await;
        server.mock_crypto_endpoints_preset().await;
        let user = user_id!("@alice:example.org");
        let phone_id: &DeviceId = device_id!("PHONE");
        let diddy = server
            .client_builder_for_crypto_end_to_end(user, device_id!("DIDDY"))
            .build()
            .await;
        diddy
            .encryption()
            .bootstrap_cross_signing(None)
            .await
            .unwrap();
        let mut devices = Box::pin(own_device_changes(&diddy).await);
        let phone = server
            .set_up_new_device_for_encryption(&diddy, phone_id, Vec::new())
            .await;
        tokio::time::timeout(Duration::from_secs(10), devices.next())
            .await
            .expect("the new device is not noticed");
        assert_eq!(status_snapshot(&diddy).await.other_unverified, 1);
        let queue = Arc::new(Mutex::new(PendingToDeviceMessages::default()));
        let _traffic = server.capture_put_to_device_traffic(queue.clone()).await;

        let device = diddy
            .encryption()
            .get_device(user, phone_id)
            .await
            .unwrap()
            .unwrap();
        let request = device.request_verification().await.unwrap();
        deliver(&server, &queue, &phone).await;
        let incoming = phone
            .encryption()
            .get_verification_request(user, request.flow_id())
            .await
            .unwrap();
        incoming.accept().await.unwrap();
        deliver(&server, &queue, &diddy).await;
        incoming.start_sas().await.unwrap().unwrap();
        deliver(&server, &queue, &diddy).await;

        let sas = diddy
            .encryption()
            .get_verification(user, request.flow_id())
            .await
            .unwrap()
            .sas()
            .unwrap();
        let (stages, mut received) = tokio::sync::mpsc::unbounded_channel();
        let follower = tokio::spawn(follow_sas(sas, move |stage| {
            let _ = stages.send(stage);
        }));

        let emojis = tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                deliver(&server, &queue, &phone).await;
                deliver(&server, &queue, &diddy).await;
                while let Ok(stage) = received.try_recv() {
                    if let VerificationStage::Emoji { emojis, .. } = stage {
                        return emojis;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the keys were never exchanged");
        assert_eq!(emojis.len(), 7);
        follower.abort();
    }

    /// An account that signs in through an OAuth issuer and has an identity to
    /// lose, with everything but the upload of the next one answered.
    async fn account_to_reset(server: &MatrixMockServer) -> Client {
        let client = server.client_builder().logged_in_with_oauth().build().await;
        server.mock_upload_keys().ok().mount().await;
        server
            .mock_upload_cross_signing_signatures()
            .ok()
            .mount()
            .await;
        {
            let _accepted = server
                .mock_upload_cross_signing_keys()
                .ok()
                .mount_as_scoped()
                .await;
            client
                .encryption()
                .bootstrap_cross_signing(None)
                .await
                .unwrap();
        }
        // No backup and no secret storage.
        let not_found = ResponseTemplate::new(404)
            .set_body_json(json!({ "errcode": "M_NOT_FOUND", "error": "Not found" }));
        Mock::given(method("GET"))
            .and(path_regex(r"/room_keys/version$"))
            .respond_with(not_found.clone())
            .mount(server.server())
            .await;
        Mock::given(method("GET"))
            .and(path_regex(r"/account_data/"))
            .respond_with(not_found)
            .mount(server.server())
            .await;
        Mock::given(method("PUT"))
            .and(path_regex(r"/account_data/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(server.server())
            .await;
        client
    }

    const SOON: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn an_approved_reset_ends_at_a_new_identity() {
        let server = MatrixMockServer::new().await;
        let client = account_to_reset(&server).await;
        let before = own_master_key(&client).await.unwrap();
        assert!(before.is_some());
        // Not approved yet when asked twice.
        server
            .mock_upload_cross_signing_keys()
            .uiaa_stable_oauth("oauth_session", None)
            .up_to_n_times(2)
            .expect(2)
            .mount()
            .await;
        server
            .mock_upload_cross_signing_keys()
            .ok()
            .expect(1)
            .mount()
            .await;

        let slot = ResetSlot::default();
        let step = begin_reset(&client, None, &slot).await.unwrap();
        assert!(
            matches!(&step, ResetStep::Approve { url } if url.starts_with(&server.uri())),
            "not asked for an approval"
        );
        assert_eq!(
            finish_reset(&client, &slot, SOON).await.unwrap(),
            ResetEnd::Reset
        );
        assert_ne!(own_master_key(&client).await.unwrap(), before);
        assert!(pending_reset(&slot).is_none());
    }

    #[tokio::test]
    async fn a_cancelled_reset_keeps_the_identity_and_the_backup() {
        let server = MatrixMockServer::new().await;
        let client = account_to_reset(&server).await;
        let before = own_master_key(&client).await.unwrap();
        server
            .mock_upload_cross_signing_keys()
            .uiaa_unstable_oauth()
            .mount()
            .await;
        Mock::given(method("DELETE"))
            .and(path_regex(r"/room_keys/version/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(0)
            .mount(server.server())
            .await;

        let slot = ResetSlot::default();
        begin_reset(&client, None, &slot).await.unwrap();
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            let pending = pending_reset(&slot).clone().unwrap();
            pending.cancel().await;
        };
        let (end, ()) = tokio::join!(finish_reset(&client, &slot, SOON), cancel);
        assert_eq!(end.unwrap(), ResetEnd::Cancelled);
        assert_eq!(own_master_key(&client).await.unwrap(), before);
        assert!(pending_reset(&slot).is_none());
    }

    #[tokio::test]
    async fn an_approval_address_that_is_no_web_page_is_refused() {
        let server = MatrixMockServer::new().await;
        let client = account_to_reset(&server).await;
        Mock::given(method("POST"))
            .and(path_regex(r"/keys/device_signing/upload$"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({
                "session": "secret_session",
                "flows": [{ "stages": ["m.oauth"] }],
                "params": { "m.oauth": { "url": "file:///etc/hosts" } },
            })))
            .mount(server.server())
            .await;

        let slot = ResetSlot::default();
        let err = begin_reset(&client, None, &slot).await.err().unwrap();
        let text = format!("{err:#}");
        assert!(text.contains("not a web page"), "{text}");
        assert!(!text.contains("hosts") && !text.contains("secret_session"));
        assert!(pending_reset(&slot).is_none());
    }

    #[tokio::test]
    async fn a_password_server_is_reset_at_once() {
        let server = MatrixMockServer::new().await;
        let client = account_to_reset(&server).await;
        let before = own_master_key(&client).await.unwrap();
        server
            .mock_upload_cross_signing_keys()
            .error_uiaa_password()
            .up_to_n_times(2)
            .mount()
            .await;
        server.mock_upload_cross_signing_keys().ok().mount().await;

        let slot = ResetSlot::default();
        let err = begin_reset(&client, None, &slot).await.err().unwrap();
        assert!(err.is::<PasswordRequired>());
        assert_eq!(own_master_key(&client).await.unwrap(), before);
        let step = begin_reset(&client, Some("secret".into()), &slot)
            .await
            .unwrap();
        assert!(step == ResetStep::Done);
        assert_ne!(own_master_key(&client).await.unwrap(), before);
    }

    #[test]
    fn unrelated_recovery_failures_keep_their_detail() {
        let err = recover_error(RecoveryError::SecretStorage(
            SecretStorageError::MissingKeyInfo { key_id: None },
        ));
        assert!(!is_wrong_recovery_key(&RecoveryError::SecretStorage(
            SecretStorageError::MissingKeyInfo { key_id: None },
        )));
        assert!(format!("{err:#}").starts_with("That recovery key or passphrase did not work: "));
    }
}
