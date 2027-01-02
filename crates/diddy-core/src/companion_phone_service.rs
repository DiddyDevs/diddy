//! Thin glue of the phone's side of "Phone as camera & mic" (#90): hears the computer, joins and
//! leaves its call and lets the clock of [`crate::companion_phone`] run. Reported to the UI with
//! [`CoreEvent::PhoneRole`].

use std::sync::{Mutex as StdMutex, MutexGuard, PoisonError};

use anyhow::{Context as _, Result};
use matrix_sdk::Client;
use matrix_sdk::deserialized_responses::{EncryptionInfo, VerificationState};
use matrix_sdk::ruma::UserId;
use matrix_sdk::ruma::events::AnyToDeviceEvent;
use matrix_sdk::ruma::serde::Raw;
use serde_json::Value;
use tracing::{debug, warn};
use web_time::{Duration, Instant};

use crate::companion::{CONTROL, CompanionMedia, REQUEST};
use crate::companion_phone::{PhoneRole, PhoneRoleView, Task, parse_control, parse_request};
use crate::companion_service::send;
use crate::events::CoreEvent;
use crate::service::{Core, CoreFuture};
use crate::tasks::task::JoinHandle;
use crate::{CallAudio, CallSessionView, CallStatus};

const TICK: Duration = Duration::from_secs(1);

/// This device as the phone of the user's computer, owned by [`Core`].
#[derive(Default)]
pub(crate) struct PhoneRoles(StdMutex<State>);

#[derive(Default)]
struct State {
    role: PhoneRole,
    shown: PhoneRoleView,
    worker: Option<Worker>,
}

struct Worker {
    tasks: async_channel::Sender<Task>,
    handle: JoinHandle<()>,
}

/// Turns the camera on once the user allows it, if it is still wanted by then. `turn_on` has
/// to hand over its command before it returns: nothing may come between the check and that, so
/// that a later "off" stays later.
async fn allowed_camera<F: Future<Output = Result<()>>>(
    permission: impl Future<Output = Result<()>>,
    role: &StdMutex<State>,
    request_id: &str,
    turn_on: impl FnOnce() -> F,
) -> Result<()> {
    permission.await?;
    let turning = {
        let state = role.lock().unwrap_or_else(PoisonError::into_inner);
        state.role.wants_camera(request_id).then(turn_on)
    };
    match turning {
        Some(turning) => turning.await,
        None => Ok(()),
    }
}

/// The content of the computer's message, if it is one from an own device: only encrypted, so
/// that the encryption says who sent it.
fn from_computer(
    event: &Value,
    encryption: Option<&EncryptionInfo>,
    own_user: &UserId,
    verified_only: bool,
) -> Option<(String, Value)> {
    let encryption = encryption?;
    let kind = event["type"].as_str()?;
    if ![REQUEST, CONTROL].contains(&kind)
        || event["sender"].as_str() != Some(own_user.as_str())
        || encryption.sender != own_user
        || verified_only && encryption.verification_state != VerificationState::Verified
    {
        return None;
    }
    let content = event["content"].clone();
    // A request speaks for the device that sent it.
    let honest = kind != REQUEST
        || encryption
            .sender_device
            .as_ref()
            .is_none_or(|device| content["device_id"].as_str() == Some(device.as_str()));
    honest.then(|| (kind.to_owned(), content))
}

use crate::retention::now_ms;

impl Core {
    /// Lets the user's computers ask for this device as camera and microphone, until the session
    /// ends. Does nothing when it already listens.
    pub fn listen_for_computer(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            core.start_phone_worker(&client)
        })
    }

    /// "Join" on the question of the computer.
    pub fn accept_computer(&self, media: CompanionMedia) {
        self.update_phone_role(|role| role.accept(media, Instant::now()));
    }

    /// "Not Now".
    pub fn decline_computer(&self) {
        self.update_phone_role(PhoneRole::decline);
    }

    /// Stops being the computer's camera and microphone.
    pub fn leave_computer(&self) {
        self.update_phone_role(PhoneRole::leave);
    }

    pub fn switch_for_computer(&self, microphone: Option<bool>, camera: Option<bool>) {
        self.update_phone_role(|role| role.switch(microphone, camera, Instant::now()));
    }

    /// Whether the system has put the app into the background, where the camera pauses.
    pub fn set_in_background(&self, background: bool) {
        #[cfg(feature = "livekit")]
        diddy_call::phone_camera::set_away(background);
        self.update_phone_role(|role| role.set_background(background, Instant::now()));
    }

    fn update_phone_role(&self, change: impl FnOnce(&mut PhoneRole) -> Vec<Task>) {
        // Held while queueing and telling, so that nothing is reordered.
        let mut state = self.lock_phone_role();
        for task in change(&mut state.role) {
            if let Some(worker) = &state.worker {
                let _ = worker.tasks.try_send(task);
            }
        }
        let view = state.role.view();
        if view != state.shown {
            state.shown = view.clone();
            self.emit(CoreEvent::PhoneRole(view));
        }
    }

    fn lock_phone_role(&self) -> MutexGuard<'_, State> {
        self.calls()
            .phone_roles
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn start_phone_worker(&self, client: &Client) -> Result<()> {
        let own_user = client.user_id().context("not signed in")?.to_owned();
        let own_device = client.device_id().context("not signed in")?.to_string();
        let mut state = self.lock_phone_role();
        if state
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.handle.is_finished())
        {
            return Ok(());
        }
        state.role = PhoneRole::new(own_device);
        let (tasks, to_do) = async_channel::unbounded::<Task>();
        let (heard, messages) = async_channel::unbounded();
        let core = self.downgrade();
        let handler = client.add_event_handler(
            move |event: Raw<AnyToDeviceEvent>, encryption: Option<EncryptionInfo>| {
                let message = core.upgrade().and_then(|core| {
                    let event = serde_json::from_str(event.json().get()).ok()?;
                    let verified_only = core.calls_verified_only();
                    from_computer(&event, encryption.as_ref(), &own_user, verified_only)
                });
                let heard = heard.clone();
                async move {
                    if let Some(message) = message {
                        let _ = heard.try_send(message);
                    }
                }
            },
        );
        let listening = client.event_handler_drop_guard(handler);
        let client = client.clone();
        let core = self.downgrade();
        let handle = self.spawn(async move {
            let _listening = listening;
            let work = async {
                while let Ok(task) = to_do.recv().await {
                    let Some(core) = core.upgrade() else { return };
                    core.do_for_computer(&client, task).await;
                }
            };
            let receive = async {
                while let Ok((kind, content)) = messages.recv().await {
                    let Some(core) = core.upgrade() else { return };
                    core.update_phone_role(|role| {
                        let now = Instant::now();
                        if kind == REQUEST {
                            if let Some(request) = parse_request(&content) {
                                role.ask(request, now_ms(), now);
                            }
                            Vec::new()
                        } else {
                            parse_control(&content)
                                .map_or_else(Vec::new, |control| role.control(control, now))
                        }
                    });
                }
            };
            let clock = async {
                loop {
                    crate::tasks::time::sleep(TICK).await;
                    let Some(core) = core.upgrade() else { return };
                    core.update_phone_role(|role| role.tick(Instant::now()));
                }
            };
            tokio::select! {
                () = work => {}
                () = receive => {}
                () = clock => {}
            }
        });
        state.worker = Some(Worker { tasks, handle });
        Ok(())
    }

    async fn do_for_computer(&self, client: &Client, task: Task) {
        match task {
            Task::Tell(message) => {
                if let Err(err) = send(client, &message, self.to_device_strategy()).await {
                    warn!("the computer was not told: {err:#}");
                }
            }
            Task::Join {
                request_id,
                room_id,
            } => {
                // The call plays on the computer.
                let silent = CallAudio {
                    muted: true,
                    deafened: true,
                };
                let joined = self.join_call(room_id, silent, false).await;
                if let Err(err) = &joined {
                    warn!("joining the computer's call failed: {err:#}");
                }
                self.update_phone_role(|role| match joined {
                    Ok(()) => role.joined(&request_id, Instant::now()),
                    Err(_) => role.call_ended(&request_id),
                });
            }
            Task::Leave => {
                if let Err(err) = self.leave_call().await {
                    debug!("leaving the computer's call failed: {err:#}");
                }
            }
            Task::Switch { microphone, camera } => {
                if let Some(on) = microphone
                    && let Err(err) = self.set_call_muted(!on).await
                {
                    warn!("the microphone could not be switched: {err:#}");
                }
                match camera {
                    // The user may be asked for the camera first: microphone, leaving and
                    // what the computer is told do not wait for the answer.
                    Some(true) => {
                        let core = self.clone();
                        self.spawn(async move { core.start_camera_for_computer().await });
                    }
                    Some(false) => {
                        if let Err(err) = self.set_call_camera(false).await {
                            warn!("the camera could not be switched off: {err:#}");
                        }
                    }
                    None => {}
                }
            }
        }
    }

    async fn start_camera_for_computer(&self) {
        let Some((request_id, room_id)) = ({
            let state = self.lock_phone_role();
            let request_id = state.role.in_call_for().map(str::to_owned);
            request_id.zip(state.shown.work.as_ref().map(|work| work.room_id.clone()))
        }) else {
            return;
        };
        let started = allowed_camera(
            self.camera_permission(),
            &self.calls().phone_roles.0,
            &request_id,
            || self.turn_camera_on(),
        )
        .await;
        if let Err(err) = &started {
            warn!("the camera could not be switched on: {err:#}");
            // Nobody wants to hear about a camera that was called off meanwhile.
            if self.lock_phone_role().role.wants_camera(&request_id) {
                let failure = err
                    .downcast_ref::<crate::CallFailure>()
                    .cloned()
                    .unwrap_or(crate::CallFailure::CameraStart);
                self.emit(CoreEvent::PhoneCameraFailed(room_id, failure));
            }
        }
        self.update_phone_role(|role| {
            role.camera_done(&request_id, started.is_err(), Instant::now())
        });
    }

    /// The call this device is in changed.
    #[cfg_attr(
        not(any(feature = "livekit", target_family = "wasm")),
        allow(dead_code)
    )]
    pub(crate) fn phone_role_follows_call(&self, session: Option<&CallSessionView>) {
        let running = session.filter(|session| !matches!(session.status, CallStatus::Ended(_)));
        self.update_phone_role(|role| {
            // Until the join is through, this is about the call before.
            let Some(request_id) = role.in_call_for().map(str::to_owned) else {
                return Vec::new();
            };
            let Some(session) = running else {
                return role.call_ended(&request_id);
            };
            let own_user = session
                .participants
                .iter()
                .find(|person| person.is_local)
                .map(|person| person.user_id.clone());
            let computer = session.participants.iter().any(|person| {
                Some(&person.user_id) == own_user.as_ref()
                    && person.device_id.as_deref() == role.computer()
            });
            let sends = CompanionMedia {
                camera: session.camera_on,
                microphone: !session.muted,
                screen: false,
            };
            role.observe(sends, computer, Instant::now())
        });
    }

    /// Stops listening for the computer; the next session starts over.
    pub(crate) fn stop_phone_worker(&self) {
        let mut state = self.lock_phone_role();
        if let Some(worker) = state.worker.take() {
            worker.handle.abort();
        }
        state.role = PhoneRole::default();
        if state.shown != PhoneRoleView::default() {
            state.shown = PhoneRoleView::default();
            self.emit(CoreEvent::PhoneRole(PhoneRoleView::default()));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::companion_service::tests::encryption;
    use matrix_sdk::ruma::user_id;
    use serde_json::json;

    use super::*;

    /// A phone that works for its computer, which wants its camera.
    fn working() -> StdMutex<State> {
        let now = Instant::now();
        let request = parse_request(&json!({
            "v": 1, "request_id": "r1", "room_id": "!r:example.org", "room_name": "",
            "device_id": "PC", "camera": true, "confirms_join": true,
        }))
        .expect("a request");
        let mut role = PhoneRole::new("PHONE".into());
        role.ask(request, 0, now);
        let _ = role.accept(
            CompanionMedia {
                camera: true,
                microphone: false,
                screen: false,
            },
            now,
        );
        let _ = role.joined("r1", now);
        let confirmed = json!({ "v": 1, "request_id": "r1", "confirmed": true });
        let _ = role.control(parse_control(&confirmed).expect("a control"), now);
        StdMutex::new(State {
            role,
            ..State::default()
        })
    }

    #[tokio::test]
    async fn what_happens_during_the_permission_question_counts() {
        type Meanwhile = fn(&mut PhoneRole);
        let cases: [(&str, Meanwhile, bool); 4] = [
            ("nothing", |_| {}, true),
            (
                "called off",
                |role| {
                    let off = json!({ "v": 1, "request_id": "r1", "camera": false });
                    let control = parse_control(&off).expect("a control");
                    let _ = role.control(control, Instant::now());
                },
                false,
            ),
            ("disconnected", |role| drop(role.leave()), false),
            (
                "in the background",
                |role| drop(role.set_background(true, Instant::now())),
                false,
            ),
        ];
        for (what, meanwhile, on) in cases {
            let role = working();
            let (answer, answered) = tokio::sync::oneshot::channel::<()>();
            let mut turned_on = false;
            let camera = allowed_camera(
                async { answered.await.context("no answer") },
                &role,
                "r1",
                || {
                    turned_on = true;
                    std::future::ready(Ok(()))
                },
            );
            let user = async {
                meanwhile(&mut role.lock().expect("not poisoned").role);
                answer.send(()).expect("asked");
            };
            let (camera, ()) = tokio::join!(camera, user);
            camera.expect("no error");
            assert_eq!(turned_on, on, "{what}");
        }
    }

    /// Whoever could ask would open the microphone and the camera.
    #[test]
    fn only_an_own_device_with_encryption_may_ask() {
        let me = user_id!("@me:example.org");
        let other = user_id!("@other:example.org");
        let event = |sender: &UserId, kind: &str, device: &str| json!({ "type": kind, "sender": sender, "content": { "device_id": device } });
        let own = encryption(me, "PC", false);
        let asks = event(me, REQUEST, "PC");
        assert!(from_computer(&asks, Some(&own), me, false).is_some());
        assert!(from_computer(&asks, None, me, false).is_none());
        assert!(from_computer(&asks, Some(&encryption(other, "PC", true)), me, false).is_none());
        assert!(from_computer(&event(other, REQUEST, "PC"), Some(&own), me, false).is_none());
        assert!(from_computer(&event(me, REQUEST, "LAPTOP"), Some(&own), me, false).is_none());
        assert!(from_computer(&event(me, "m.room_key", "PC"), Some(&own), me, false).is_none());
        // Calls for verified devices only.
        assert!(from_computer(&asks, Some(&own), me, true).is_none());
        assert!(from_computer(&asks, Some(&encryption(me, "PC", true)), me, true).is_some());
    }
}
