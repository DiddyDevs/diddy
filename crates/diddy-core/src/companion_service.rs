//! Thin glue of "Phone as camera & mic" (#90): sends and receives the
//! messages of [`crate::companion`] and lets its clock run. Reported to the
//! UI with [`CoreEvent::Companion`].

use std::sync::Mutex as StdMutex;
use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::tasks::task::JoinHandle;
use anyhow::{Context, Result, bail, ensure};
use matrix_sdk::Client;
use matrix_sdk::deserialized_responses::{EncryptionInfo, VerificationState};
use matrix_sdk::ruma::events::{AnyToDeviceEvent, AnyToDeviceEventContent};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{DeviceId, RoomId, UserId};
use matrix_sdk_base::crypto::CollectStrategy;
use rand::RngExt as _;
use serde_json::Value;
use tokio::sync::oneshot;
use tracing::{debug, warn};

use crate::companion::{
    Companion, CompanionDevice, CompanionMedia, CompanionView, Outgoing, PhoneState, Request,
    STATE, candidates, parse_state, recipients,
};
use crate::events::CoreEvent;
use crate::service::{Core, CoreFuture};

const TICK: Duration = Duration::from_secs(1);
/// How long leaving a call or the session waits for the phone to be told.
#[cfg(any(feature = "livekit", target_family = "wasm"))]
const FLUSH_WITHIN: Duration = Duration::from_secs(3);

/// The phone of this account's call, owned by [`Core`].
#[derive(Default)]
pub(crate) struct Companions(StdMutex<State>);

#[derive(Default)]
struct State {
    companion: Companion,
    /// What the UI was told last.
    shown: Option<CompanionView>,
    /// Sends and receives; started with the first request of a session.
    worker: Option<Worker>,
}

struct Worker {
    outbox: async_channel::Sender<Queued>,
    task: JoinHandle<()>,
}

/// One entry of the outbox: what to send, and whom to tell once it (and so
/// everything before it) went out.
struct Queued {
    message: Option<Outgoing>,
    done: Option<oneshot::Sender<Result<()>>>,
}

impl State {
    /// Queues in order, so an `end` never overtakes the request it is for.
    fn queue(&self, message: Option<Outgoing>, done: Option<oneshot::Sender<Result<()>>>) {
        if let Some(worker) = &self.worker {
            let _ = worker.outbox.try_send(Queued { message, done });
        }
    }
}

/// The phone's message in a to-device event, if it is one from an own device:
/// only encrypted, so that the encryption says who sent it. With calls for
/// "Only verified devices", the phone has to be verified too.
fn own_phone_state(
    event: &Value,
    encryption: Option<&EncryptionInfo>,
    own_user: &UserId,
    verified_only: bool,
) -> Option<PhoneState> {
    let encryption = encryption?;
    if event["type"] != STATE
        || event["sender"].as_str() != Some(own_user.as_str())
        || encryption.sender != own_user
        || verified_only && encryption.verification_state != VerificationState::Verified
    {
        return None;
    }
    let state = parse_state(&event["content"])?;
    let sender_is_phone = encryption
        .sender_device
        .as_ref()
        .is_none_or(|device| device.as_str() == state.device_id);
    sender_is_phone.then_some(state)
}

/// Sends to our own devices, always encrypted. Fails when no device got it.
pub(crate) async fn send(
    client: &Client,
    message: &Outgoing,
    strategy: CollectStrategy,
) -> Result<()> {
    let own_user = client.user_id().context("not signed in")?;
    let encryption = client.encryption();
    let mut devices = Vec::new();
    for id in &message.devices {
        let id = <&DeviceId>::from(id.as_str());
        if let Some(device) = encryption.get_device(own_user, id).await? {
            devices.push(device);
        }
    }
    ensure!(
        !devices.is_empty(),
        diddy_i18n::t!("Your phone is no longer signed in.")
    );
    let content = Raw::new(&message.content)?.cast_unchecked::<AnyToDeviceEventContent>();
    let failed = diddy_to_device::send_encrypted(
        client,
        devices.iter().collect(),
        message.event_type,
        content,
        strategy,
    )
    .await
    .map_err(crate::tasks::error)?;
    ensure!(
        failed.len() < devices.len(),
        diddy_i18n::t!("The message to your phone could not be encrypted.")
    );
    Ok(())
}

impl Core {
    /// The account's other devices that can be asked, the most recently
    /// active first.
    pub fn companion_devices(&self) -> CoreFuture<Vec<CompanionDevice>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.find_companions(&client).await
        })
    }

    /// Asks `chosen`, or every other device of ours, to join the call we are
    /// in and send `wanted`. The answer arrives as [`CoreEvent::Companion`].
    pub fn ask_companion(&self, chosen: Option<String>, wanted: CompanionMedia) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.ask_companion_inner(chosen, wanted).await })
    }

    /// Switches the connected phone's microphone or camera.
    pub fn switch_companion(&self, microphone: Option<bool>, camera: Option<bool>) {
        self.update_companion(|companion| companion.switch(microphone, camera));
    }

    /// Disconnects the phone, calls off the request or clears its outcome.
    pub fn end_companion(&self) {
        self.update_companion(Companion::end);
    }

    async fn find_companions(&self, client: &Client) -> Result<Vec<CompanionDevice>> {
        let own_user = client.user_id().context("not signed in")?;
        let own_device = client.device_id().context("not signed in")?;
        let verified_only = self.calls_verified_only();
        let with_keys: Vec<String> = client
            .encryption()
            .get_user_devices(own_user)
            .await
            .map_err(crate::tasks::error)?
            .devices()
            .filter(|device| !verified_only || device.is_verified())
            .map(|device| device.device_id().to_string())
            .collect();
        // Without the server's list the devices still have their IDs.
        let listed = match client.devices().await {
            Ok(response) => response.devices,
            Err(err) => {
                debug!("listing the devices to ask failed: {err}");
                Vec::new()
            }
        };
        let listed = listed
            .into_iter()
            .map(|device| {
                (
                    device.device_id.to_string(),
                    device.display_name,
                    device.last_seen_ts.map(|ts| u64::from(ts.get())),
                )
            })
            .collect();
        Ok(candidates(listed, own_device.as_str(), &with_keys))
    }

    async fn ask_companion_inner(
        &self,
        chosen: Option<String>,
        wanted: CompanionMedia,
    ) -> Result<()> {
        ensure!(wanted.any(), diddy_i18n::t!("Choose what the phone sends."));
        let Some((room_id, legacy_format)) = self.current_call() else {
            bail!(diddy_i18n::t!("You are not in a call."));
        };
        // The phone apps only know the older kind of call.
        ensure!(
            legacy_format,
            diddy_i18n::t!(
                "The Diddy phone apps cannot join this kind of call yet. It works in calls that were started in Diddy."
            )
        );
        let client = self.client().await?;
        let devices = recipients(&self.find_companions(&client).await?, chosen.as_deref());
        ensure!(
            !devices.is_empty(),
            diddy_i18n::t!(
                "No other device of yours was found. Sign in to Diddy on your phone first."
            )
        );
        let room_name = match client.get_room(&RoomId::parse(&room_id)?) {
            Some(room) => crate::room_state::room_name(&room).await,
            None => String::new(),
        };
        let request = Request {
            id: hex::encode(rand::rng().random::<[u8; 16]>()),
            room_id,
            room_name,
            own_device: client.device_id().context("not signed in")?.to_string(),
            wanted,
            devices,
        };
        let sent_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_millis() as u64);
        self.start_companion_worker(&client);
        self.update_companion(|companion| companion.ask(request, sent_at, Instant::now()));
        if let Err(err) = self.companion_outbox_empty().await {
            self.end_companion();
            return Err(err);
        }
        Ok(())
    }

    /// Changes the companion, sends what that asks for and tells the UI.
    fn update_companion(&self, change: impl FnOnce(&mut Companion) -> Vec<Outgoing>) {
        // Held while queueing and telling, so that nothing is reordered.
        let mut state = self.lock_companion();
        for message in change(&mut state.companion) {
            state.queue(Some(message), None);
        }
        if state.companion.view() != state.shown.as_ref() {
            let view = state.companion.view().cloned();
            state.shown.clone_from(&view);
            self.emit(CoreEvent::Companion(view));
        }
    }

    fn lock_companion(&self) -> std::sync::MutexGuard<'_, State> {
        self.calls()
            .companions
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Waits until everything queued so far went out; fails with the error of
    /// the last message.
    async fn companion_outbox_empty(&self) -> Result<()> {
        let (done, wait) = oneshot::channel();
        {
            let state = self.lock_companion();
            if state.worker.is_none() {
                return Ok(());
            }
            state.queue(None, Some(done));
        }
        wait.await.context("the session ended")?
    }

    fn start_companion_worker(&self, client: &Client) {
        let mut state = self.lock_companion();
        if state
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.task.is_finished())
        {
            return;
        }
        let (outbox, queued) = async_channel::unbounded::<Queued>();
        let (heard, states) = async_channel::unbounded();
        let own_user = client.user_id().map(ToOwned::to_owned);
        let verified_only = self.calls_verified_only();
        // Listening before the request goes out, so no answer is missed.
        let handler = client.add_event_handler(
            move |event: Raw<AnyToDeviceEvent>, encryption: Option<EncryptionInfo>| {
                let state = own_user.as_ref().and_then(|own_user| {
                    let event = serde_json::from_str(event.json().get()).ok()?;
                    own_phone_state(&event, encryption.as_ref(), own_user, verified_only)
                });
                let heard = heard.clone();
                async move {
                    if let Some(state) = state {
                        let _ = heard.try_send(state);
                    }
                }
            },
        );
        let listening = client.event_handler_drop_guard(handler);
        let client = client.clone();
        let core = self.downgrade();
        let strategy = self.to_device_strategy();
        let task = self.spawn(async move {
            let _listening = listening;
            let send_queued = async {
                let mut last = Ok(());
                while let Ok(Queued { message, done }) = queued.recv().await {
                    if let Some(message) = message {
                        last = send(&client, &message, strategy.clone()).await;
                        if let Err(err) = &last {
                            warn!("{} was not sent: {err:#}", message.event_type);
                        }
                    }
                    if let Some(done) = done {
                        let _ = done.send(std::mem::replace(&mut last, Ok(())));
                    }
                }
            };
            let receive = async {
                while let Ok(state) = states.recv().await {
                    let Some(core) = core.upgrade() else { return };
                    core.update_companion(|companion| companion.receive(state, Instant::now()));
                }
            };
            let clock = async {
                loop {
                    crate::tasks::time::sleep(TICK).await;
                    let Some(core) = core.upgrade() else { return };
                    core.update_companion(|companion| companion.tick(Instant::now()));
                }
            };
            tokio::select! {
                () = send_queued => {}
                () = receive => {}
                () = clock => {}
            }
        });
        state.worker = Some(Worker { outbox, task });
    }

    /// The call of `room_id` is the one we are in now (`None`: none): a phone
    /// that works for another one leaves.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    pub(crate) fn companion_follows_call(&self, room_id: Option<&str>) {
        self.update_companion(|companion| match companion.view() {
            Some(view) if Some(view.room_id.as_str()) != room_id => companion.end(),
            _ => Vec::new(),
        });
    }

    /// Ends the companion and waits a moment for the phone to be told, before
    /// the session or the app goes away.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    pub(crate) async fn close_companion(&self) {
        self.end_companion();
        match crate::tasks::time::timeout(FLUSH_WITHIN, self.companion_outbox_empty()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => debug!("the phone was not told that the call ended: {err:#}"),
            Err(_) => debug!("telling the phone that the call ended took too long"),
        }
    }

    /// Stops listening for the phone; the next session starts over.
    pub(crate) fn stop_companion_worker(&self) {
        if let Some(worker) = self.lock_companion().worker.take() {
            worker.task.abort();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use matrix_sdk::deserialized_responses::{AlgorithmInfo, VerificationLevel};
    use matrix_sdk::ruma::user_id;
    use serde_json::json;

    use super::*;

    pub(crate) fn encryption(user: &UserId, device: &str, verified: bool) -> EncryptionInfo {
        EncryptionInfo {
            sender: user.to_owned(),
            sender_device: Some(device.into()),
            forwarder: None,
            algorithm_info: AlgorithmInfo::OlmV1Curve25519AesSha2 {
                curve25519_public_key_base64: String::new(),
            },
            verification_state: if verified {
                VerificationState::Verified
            } else {
                VerificationState::Unverified(VerificationLevel::UnsignedDevice)
            },
        }
    }

    #[test]
    fn only_an_own_device_with_encryption_is_believed() {
        let me = user_id!("@me:example.org");
        let other = user_id!("@other:example.org");
        let event = |sender: &UserId, device: &str| {
            json!({
                "type": STATE,
                "sender": sender,
                "content": { "v": 1, "request_id": "r", "device_id": device, "joined": true },
            })
        };
        let own = encryption(me, "PHONE", false);
        let mine = event(me, "PHONE");
        assert!(own_phone_state(&mine, Some(&own), me, false).is_some());
        assert!(own_phone_state(&mine, None, me, false).is_none());
        let foreign = encryption(other, "PHONE", true);
        assert!(own_phone_state(&mine, Some(&foreign), me, false).is_none());
        assert!(own_phone_state(&event(other, "PHONE"), Some(&own), me, false).is_none());
        // It speaks for itself, not for another device.
        assert!(own_phone_state(&event(me, "TABLET"), Some(&own), me, false).is_none());
        // Calls for verified devices only.
        assert!(own_phone_state(&mine, Some(&own), me, true).is_none());
        assert!(own_phone_state(&mine, Some(&encryption(me, "PHONE", true)), me, true).is_some());
    }
}
