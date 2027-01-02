//! Group calls (MatrixRTC over LiveKit): the commands the UI uses and the
//! indicator of which rooms have a call running. Calls others invite us to are
//! in `incoming_call_service.rs`.
//!
//! The protocol is in `diddy-rtc` and the media work in `diddy-call`; this module only connects it to the logged-in client and the
//! event channel.
//!
//! What a call needs outside this code, the usual answers to "nobody shows up"
//! or "nobody hears me":
//! - the homeserver advertises a LiveKit transport (`/_matrix/client/v1/rtc/transports`
//!   or `rtc_foci` in `.well-known`) and supports MSC4195 `get_token`;
//! - the media keys reach the others and theirs reach us. By default they go
//!   to and are taken from every device of the call's members that can be
//!   attributed, as in Element Web and Element Call, whether or not it is
//!   verified; refused are cleartext keys, keys from another device than the
//!   one in the call, and users we verified whose identity changed since or
//!   who joined from a device they did not sign. "Only verified devices" in
//!   Settings → Calls restricts this to cross-signed devices, and only while
//!   this one is cross-signed itself (MSC4153). The call says whose key was
//!   refused (tile and lock), and while this device is not verified it says
//!   so: with the setting on nobody can hear us, without it only people who
//!   accept verified devices alone cannot. The policy is `KeyTrust` in
//!   `diddy-call`;
//! - sliding sync delivers sticky events (`matrix-sdk-ui/unstable-msc4354`),
//!   which carry the current-format memberships.

use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

#[cfg(any(feature = "livekit", target_family = "wasm"))]
use crate::tasks::task::JoinHandle;
#[cfg(any(feature = "livekit", target_family = "wasm"))]
use anyhow::Context as _;
use anyhow::Result;
#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
use anyhow::bail;
use diddy_call::{
    AudioDevices, CallAudio, CallBlock, CallEvent, CallFailure, ClipAudio, MediaDevice,
    ShareSource, VideoFrame, VoiceSettings,
};
use futures_util::{StreamExt as _, stream};
use matrix_sdk::ruma::events::room::power_levels::RoomPowerLevels;
use matrix_sdk::ruma::{OwnedRoomId, UserId};
use matrix_sdk::{Client, Room};
#[cfg(any(feature = "livekit", target_family = "wasm"))]
use matrix_sdk_ui::room_list_service::State as RoomList;
use std::collections::HashMap;
use tokio::sync::broadcast::{self, error::RecvError};
#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
use tracing::{debug, warn};

use crate::call_permissions::call_denial;
use crate::companion_phone_service::PhoneRoles;
use crate::companion_service::Companions;
use crate::events::CoreEvent;
use crate::incoming_call_service::IncomingCalls;
use crate::service::{Core, CoreFuture};
use crate::settings::{CallDeviceKind, CallDevicePreferences};

#[cfg(any(feature = "livekit", target_family = "wasm"))]
use diddy_call::{
    CallStatus,
    session::{self, CallHandle, JoinOptions},
};

/// Handle to a room's call-watcher task. Closing `stop` asks it to close its
/// `RtcRoom` cleanly instead of aborting and leaving the subscription attached
/// to the shared `RtcClient`.
#[cfg(any(feature = "livekit", target_family = "wasm"))]
struct CallWatcher {
    task: JoinHandle<()>,
    stop: async_channel::Sender<()>,
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
impl CallWatcher {
    fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    fn stop(self) {
        self.stop.close();
    }
}

/// Call state owned by [`Core`].
#[derive(Default)]
pub(crate) struct Calls {
    /// Serialises joining and leaving, which take a while.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    lifecycle: tokio::sync::Mutex<()>,
    /// The running call, readable while another join is still in flight.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    current: StdMutex<Option<CallHandle>>,
    /// The running call is in the pre-2026 membership format.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    current_is_legacy: AtomicBool,
    /// Who is in each room's call in the current format, which matrix-sdk
    /// cannot read; the observer feeds it.
    current_members: StdMutex<HashMap<OwnedRoomId, Vec<String>>>,
    /// The last participants published per room, so only changes go out.
    published: StdMutex<HashMap<OwnedRoomId, Vec<String>>>,
    /// Why we may not call, per room where we may not.
    blocked: StdMutex<HashMap<OwnedRoomId, CallBlock>>,
    /// Rooms whose call access was last checked under the cached [`JoinPlan`];
    /// regular message/typing sync updates skip `room.power_levels()` unless
    /// `m.room.power_levels` or the join plan changed, or the previous read
    /// failed.
    checked_access: StdMutex<HashMap<OwnedRoomId, JoinPlan>>,
    /// Each room's current-format observation, while one runs.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    call_watchers: StdMutex<HashMap<OwnedRoomId, CallWatcher>>,
    devices: StdMutex<CallDevicePreferences>,
    /// The microphone processing of Settings → Calls.
    voice: StdMutex<VoiceSettings>,
    /// How loud people play for us, by user ID and whether it is the sound of
    /// their screen share.
    volumes: StdMutex<HashMap<(String, bool), f32>>,
    /// By how many percent calls are turned down on this device: nothing until told.
    turned_down: AtomicU8,
    /// The switch "Share system sound" of the share menu.
    share_system_sound: AtomicBool,
    share_smooth: AtomicBool,
    /// Settings → Calls → "Only verified devices": media keys are exchanged
    /// only with cross-signed devices (MSC4153).
    verified_devices_only: AtomicBool,
    pub(crate) incoming: IncomingCalls,
    /// The phone as camera and microphone of the call (#90).
    pub(crate) companions: Companions,
    pub(crate) phone_roles: PhoneRoles,
}

/// Installs the process-wide rustls provider. The tree contains both `ring`
/// (LiveKit) and `aws-lc-rs` (matrix-sdk), so rustls cannot choose by itself and
/// would panic on the first TLS connection. Harmless if already installed.
pub(crate) fn install_tls_provider() {
    #[cfg(not(target_family = "wasm"))]
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
impl Calls {
    fn current(&self) -> Option<CallHandle> {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .filter(CallHandle::is_running)
    }

    fn set_current(&self, handle: Option<CallHandle>) {
        *self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = handle;
    }
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
impl Calls {
    fn devices(&self) -> CallDevicePreferences {
        self.devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// How loud calls play on this device, 0 to 1.
    fn volume(&self) -> f32 {
        1. - f32::from(self.turned_down.load(Ordering::Relaxed)) / 100.
    }
}

impl Calls {
    pub(crate) fn verified_devices_only(&self) -> bool {
        self.verified_devices_only.load(Ordering::Relaxed)
    }
}

impl Core {
    /// The room of the call we are in, and whether that call is in the
    /// pre-2026 format.
    pub(crate) fn current_call(&self) -> Option<(String, bool)> {
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        {
            let calls = self.calls();
            let room_id = calls.current()?.room_id().to_owned();
            Some((room_id, calls.current_is_legacy.load(Ordering::Relaxed)))
        }
        #[cfg(not(any(feature = "livekit", target_family = "wasm")))]
        None
    }

    /// Leaves the call if it is the one in `room_id`, e.g. before leaving
    /// that room.
    pub(crate) async fn leave_call_in(&self, room_id: &str) {
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        if self
            .calls()
            .current()
            .is_some_and(|call| call.room_id() == room_id)
        {
            self.leave_call_inner().await;
        }
        // Without call support there is never a call to leave.
        #[cfg(not(any(feature = "livekit", target_family = "wasm")))]
        let _ = room_id;
    }

    /// Joins the call in `room_id`, starting it if nobody is in it and leaving
    /// the current call first. Starting one rings or notifies the others; if
    /// the room is calling us, this answers. Progress arrives as
    /// [`CallEvent::Session`]; the future resolves once the call is up, or
    /// fails with a message fit for the user.
    ///
    /// `audio` is what is muted or deafened from the first moment; if we are
    /// already in the call it changes nothing. `video` is what a call we start
    /// is announced as; it does not turn the camera on.
    pub fn join_call(&self, room_id: String, audio: CallAudio, video: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.join_call_inner(room_id, audio, video).await })
    }

    /// Leaves the current call, if any. Also call this when the app quits so
    /// the membership is removed right away instead of expiring.
    pub fn leave_call(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.leave_call_inner().await;
            Ok(())
        })
    }

    /// Enqueue synchronously so a rapid start and stop cannot change order.
    pub fn set_agent_audio(&self, room: &str, mask: CallAudio) {
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        if let Some(call) = self.calls().current().filter(|c| c.room_id() == room) {
            let _ = call.agent_audio(mask);
        }
        #[cfg(not(any(feature = "livekit", target_family = "wasm")))]
        let _ = (room, mask);
    }

    /// Hands the call a command before returning, so that the call gets the
    /// commands in the order the user gave them. A task for each could be
    /// overtaken by the next one's, and leave the microphone open after push
    /// to talk closed it.
    fn call_at_once(&self, command: impl FnOnce(&CallHandle) -> Result<()>) -> CoreFuture<()> {
        let sent = self.with_call(command);
        Box::pin(async move { sent })
    }

    pub fn set_call_muted(&self, muted: bool) -> CoreFuture<()> {
        self.call_at_once(|call| call.set_muted(muted))
    }

    /// Deafening silences everybody locally.
    pub fn set_call_deafened(&self, deafened: bool) -> CoreFuture<()> {
        self.call_at_once(|call| call.set_deafened(deafened))
    }

    /// Sets how loud people play for us (#88), by user ID and whether it is the
    /// sound of their screen share, 0 to 1: in the running call and in later
    /// ones. Local playback only, nothing is sent.
    pub fn set_call_volumes(&self, volumes: HashMap<(String, bool), f32>) {
        {
            let mut stored = self
                .calls()
                .volumes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *stored == volumes {
                return;
            }
            stored.clone_from(&volumes);
        }
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        if let Some(call) = self.calls().current()
            && let Err(err) = call.set_volumes(volumes)
        {
            tracing::debug!("changing how loud people play failed: {err:#}");
        }
    }

    /// [`Self::set_call_volumes`] for one device of a person: `member_id`'s
    /// voice, or with `screen_share` their screen share. It goes before what is
    /// set for the person, and lasts until we leave the call.
    pub fn set_call_participant_volume(
        &self,
        member_id: String,
        screen_share: bool,
        volume: f32,
    ) -> CoreFuture<()> {
        self.call_at_once(|call| call.set_participant_volume(member_id, screen_share, volume))
    }

    /// Plays a soundboard clip into the call we are in and to us. Fails with a
    /// message fit for the user: one clip at a time, a second apart, and none
    /// while deafened. Once it plays there is another future, for its end.
    pub fn play_soundboard_clip(&self, clip: ClipAudio) -> CoreFuture<CoreFuture<()>> {
        let core = self.clone();
        self.run(async move { core.play_clip_inner(clip).await })
    }

    /// Ends the soundboard clip that is playing, for everybody.
    pub fn stop_soundboard_clip(&self) -> CoreFuture<()> {
        self.call_at_once(|call| call.stop_clip())
    }

    /// Shares `source`, or the default screen (on Wayland the one chosen in
    /// the desktop portal) when `None`.
    pub fn start_call_screen_share(&self, source: Option<ShareSource>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.start_screen_share_inner(source).await })
    }

    pub fn stop_call_screen_share(&self) -> CoreFuture<()> {
        self.call_at_once(|call| call.stop_screen_share())
    }

    /// Starts or stops watching `member_id`'s screen share. Until we watch it,
    /// it is neither downloaded nor played; the choice holds while that share
    /// runs.
    pub fn watch_call_screen_share(&self, member_id: String, watch: bool) -> CoreFuture<()> {
        self.call_at_once(|call| call.watch_screen_share(member_id, watch))
    }

    pub fn set_call_camera(&self, on: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.set_camera_inner(on).await })
    }

    /// Raises or lowers our hand in the call (#87). Others see it on our tile,
    /// as Element Call shows it.
    pub fn set_call_hand_raised(&self, raised: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.set_hand_raised_inner(raised).await })
    }

    /// Sends an emoji reaction in the call (#87). It shows on our tile for a
    /// few seconds, as Element Call shows it.
    pub fn send_call_reaction(&self, emoji: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.send_reaction_inner(emoji).await })
    }

    /// Loads the saved device preferences before calls can be started.
    pub fn initialize_call_devices(&self, preferences: CallDevicePreferences) {
        *self
            .calls()
            .devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = preferences;
    }

    /// Sets the microphone processing (Settings → Calls) for later calls and
    /// the running one.
    /// Unchanged settings leave the running call alone, so its echo
    /// canceller keeps what it has learned.
    pub fn set_call_voice_settings(&self, voice: VoiceSettings) {
        {
            let mut stored = self
                .calls()
                .voice
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *stored == voice {
                return;
            }
            *stored = voice;
        }
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        if let Some(call) = self.calls().current()
            && let Err(err) = call.set_voice_settings(voice)
        {
            tracing::debug!("changing the microphone processing failed: {err:#}");
        }
    }

    /// Sets how loud calls play on this device, in percent, for later calls and
    /// the running one.
    #[cfg_attr(
        not(any(feature = "livekit", target_family = "wasm")),
        allow(clippy::needless_return)
    )]
    pub fn set_call_volume(&self, percent: u8) {
        let turned_down = 100 - percent.min(100);
        if self
            .calls()
            .turned_down
            .swap(turned_down, Ordering::Relaxed)
            == turned_down
        {
            return;
        }
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        if let Some(call) = self.calls().current()
            && let Err(err) = call.set_volume(self.calls().volume())
        {
            tracing::debug!("changing the volume of the call failed: {err:#}");
        }
    }

    /// Whether a screen share sends the system sound too, for later calls and
    /// the running one.
    #[cfg_attr(
        not(any(feature = "livekit", target_family = "wasm")),
        allow(clippy::needless_return)
    )]
    pub fn set_call_share_system_sound(&self, on: bool) {
        if self.calls().share_system_sound.swap(on, Ordering::Relaxed) == on {
            return;
        }
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        if let Some(call) = self.calls().current()
            && let Err(err) = call.set_share_system_sound(on)
        {
            tracing::debug!("changing the system sound failed: {err:#}");
        }
    }

    /// Whether the next screen shares send twice the frames, for videos and games.
    pub fn set_call_share_smooth(&self, on: bool) {
        self.calls().share_smooth.store(on, Ordering::Relaxed);
    }

    /// Whether calls exchange media keys only with verified devices
    /// (Settings → Calls). Applies to the calls joined afterwards.
    pub fn set_call_verified_devices_only(&self, on: bool) {
        self.calls()
            .verified_devices_only
            .store(on, Ordering::Relaxed);
    }

    /// Switches devices in the active call before changing the preference.
    /// Selecting a camera while video is off never opens it.
    pub fn set_call_device(&self, kind: CallDeviceKind, id: Option<String>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            #[cfg(any(feature = "livekit", target_family = "wasm"))]
            let lifecycle = core.calls().lifecycle.lock().await;
            // A camera takes as long to start as the app is away: the call has the
            // command, and leaving it must not wait for the answer.
            #[cfg(any(feature = "livekit", target_family = "wasm"))]
            {
                let camera = core.calls().current();
                match camera.filter(|_| kind == CallDeviceKind::Camera) {
                    Some(call) => {
                        let switched = call.set_camera_device(id.clone());
                        drop(lifecycle);
                        switched.await?;
                    }
                    None => core.switch_device(kind, id.clone()).await?,
                }
            }
            #[cfg(not(any(feature = "livekit", target_family = "wasm")))]
            core.switch_device(kind, id.clone()).await?;
            core.calls()
                .devices
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_device(kind, id);
            Ok(())
        })
    }

    pub fn call_audio_devices(&self) -> CoreFuture<AudioDevices> {
        self.run(async move { blocking_audio_devices().await })
    }

    pub fn call_camera_devices(&self) -> CoreFuture<Vec<MediaDevice>> {
        self.run(async move {
            #[cfg(any(feature = "livekit", target_family = "wasm"))]
            {
                session::list_camera_devices().await
            }
            #[cfg(not(any(feature = "livekit", target_family = "wasm")))]
            {
                Ok(Vec::new())
            }
        })
    }

    /// Screens and windows that can be shared.
    pub fn call_share_sources(&self) -> CoreFuture<Vec<ShareSource>> {
        self.run(async move { blocking_share_sources().await })
    }

    /// What somebody about to share their screen can choose from, or `None` where the system (or
    /// the browser) has them choose itself.
    pub fn call_share_choices(&self) -> CoreFuture<Option<Vec<ShareSource>>> {
        self.run(async move { blocking_share_choices().await })
    }

    /// A small picture of the screen `source`, to tell the screens apart. `None` where there is
    /// none to be had.
    pub fn call_share_preview(&self, source: ShareSource) -> CoreFuture<Option<VideoFrame>> {
        self.run(async move { blocking_share_preview(source).await })
    }

    /// Publishes which rooms have a call and who is in it, in the format
    /// matrix-sdk reads and, with call support, in the current one too.
    pub(crate) async fn watch_room_calls(self, client: Client) {
        // This runs once per login, on a client of its own.
        self.reset_call_observation();
        let mut updates = client.subscribe_to_all_room_updates();
        // Rooms restored from the store are known before sync touches them.
        // Every room gets its gated observation here as well (#594): an
        // encrypted membership can be decrypted after sync delivered it,
        // then without a room update arriving, and only an installed
        // observation notices it. Until a membership is live the observation
        // waits on the room's sticky events and does no I/O.
        let restored = client.joined_rooms();
        for room in &restored {
            self.watch_call(room);
            // A call in the older format is in the store. The server sends it
            // no second time, so nothing else would show it.
            self.refresh_room_call(room);
        }
        self.refresh_call_access_batch(restored).await;
        loop {
            let (rooms, recheck_all) = match updates.recv().await {
                Ok(update) => {
                    // A room we left cannot be calling us any more.
                    for room_id in update.left.keys() {
                        self.dismiss_incoming_call(room_id.as_str());
                        self.forget_room_call(room_id);
                    }
                    let joined: Vec<(Room, bool)> = update
                        .joined
                        .iter()
                        .filter_map(|(id, joined_update)| {
                            let room = client.get_room(id)?;
                            let power_levels_changed = crate::room_settings::has_state_type(
                                &joined_update.state,
                                &joined_update.timeline.events,
                                is_power_levels_event,
                            );
                            Some((room, power_levels_changed))
                        })
                        .collect();
                    (joined, false)
                }
                Err(RecvError::Lagged(_)) => {
                    self.calls()
                        .checked_access
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clear();
                    (
                        client
                            .joined_rooms()
                            .into_iter()
                            .map(|room| (room, true))
                            .collect(),
                        true,
                    )
                }
                Err(RecvError::Closed) => break,
            };
            let mut to_check = Vec::new();
            for (room, power_levels_changed) in rooms {
                self.watch_call(&room);
                let participants_changed = self.refresh_room_call(&room);
                let plan = self.button_join_plan(&room);
                let already_checked = !recheck_all
                    && !power_levels_changed
                    && !participants_changed
                    && self
                        .calls()
                        .checked_access
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(room.room_id())
                        == Some(&plan);
                if !already_checked {
                    to_check.push(room);
                }
            }
            if !to_check.is_empty() {
                self.refresh_call_access_batch(to_check).await;
            }
        }
    }

    // Install every watcher before waiting on the store. A batch has at most
    // one entry per room and finishes before the next update (including leaves).
    async fn refresh_call_access_batch(&self, rooms: Vec<Room>) {
        let changed = StdMutex::new(Vec::new());
        let checks = rooms.into_iter().map(|room| {
            let changed = &changed;
            async move {
                if self.check_call_access(&room).await {
                    changed
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(room.room_id().to_owned());
                }
            }
        });
        run_access_checks(checks).await;
        self.publish_call_access(
            &changed
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    /// Publishes who is in `room`'s call when that changes, from the format
    /// matrix-sdk reads and the current one the observer feeds.
    /// Returns `true` if the published participant set changed.
    fn refresh_room_call(&self, room: &Room) -> bool {
        let mut participants = room_call_participants(room);
        if let Some(members) = self
            .calls()
            .current_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(room.room_id())
        {
            participants.extend(members.iter().cloned());
        }
        participants.sort();
        participants.dedup();

        let mut published = self
            .calls()
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = published.get(room.room_id());
        if previous == Some(&participants) || (previous.is_none() && participants.is_empty()) {
            return false;
        }
        published.insert(room.room_id().to_owned(), participants.clone());
        drop(published);
        self.emit(CoreEvent::Call(CallEvent::RoomCall {
            room_id: room.room_id().to_string(),
            participants,
        }));
        self.follow_legacy_call_members(room);
        true
    }

    /// How a join from the room's call button would go.
    fn button_join_plan(&self, room: &Room) -> JoinPlan {
        let own_user = room.own_user_id();
        let in_legacy_call = !starts_call(&room_call_participants(room), own_user.as_str());
        let in_current_call = self
            .calls()
            .current_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(room.room_id())
            .is_some_and(|members| !starts_call(members, own_user.as_str()));
        plan_join(None, in_legacy_call, in_current_call)
    }

    /// Publishes why we may not call in `room`, when that changes.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    async fn refresh_call_access(&self, room: &Room) {
        if self.check_call_access(room).await {
            self.publish_call_access(&[room.room_id().to_owned()]);
        }
    }

    /// Notes why we may not call in `room`. Returns `true` if that changed and
    /// has to be published.
    async fn check_call_access(&self, room: &Room) -> bool {
        let plan = self.button_join_plan(room);
        let levels = room.power_levels().await;
        {
            let mut checked = self
                .calls()
                .checked_access
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if levels.is_ok() {
                checked.insert(room.room_id().to_owned(), plan);
            } else {
                checked.remove(room.room_id());
            }
        }
        let denial = permission_denial(&levels, room.own_user_id(), plan);
        let mut blocked = self
            .calls()
            .blocked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if blocked.get(room.room_id()).copied() == denial {
            return false;
        }
        match denial {
            Some(denial) => blocked.insert(room.room_id().to_owned(), denial),
            None => blocked.remove(room.room_id()),
        };
        true
    }

    /// Publishes the access of the `changed` rooms as it is now. A call watcher
    /// may have checked one of them again while its batch was still running, so
    /// the lock is held until the event is queued: no event reports older access
    /// than one queued before it.
    fn publish_call_access(&self, changed: &[OwnedRoomId]) {
        if changed.is_empty() {
            return;
        }
        let blocked = self
            .calls()
            .blocked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.emit(CoreEvent::Call(CallEvent::RoomCallAccess {
            rooms: current_access(changed, &blocked),
        }));
    }

    /// Stops following `room_id`'s call and clears what was published for it,
    /// so a room we left stops showing a call.
    fn forget_room_call(&self, room_id: &OwnedRoomId) {
        self.calls()
            .current_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(room_id);
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        if let Some(watcher) = self
            .calls()
            .call_watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(room_id)
        {
            watcher.stop();
        }
        self.calls()
            .checked_access
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(room_id);
        let was_blocked = self
            .calls()
            .blocked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(room_id)
            .is_some();
        if was_blocked {
            self.publish_call_access(std::slice::from_ref(room_id));
        }
        let published = self
            .calls()
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(room_id)
            .is_some();
        if published {
            self.emit(CoreEvent::Call(CallEvent::RoomCall {
                room_id: room_id.to_string(),
                participants: Vec::new(),
            }));
        }
    }

    /// Follows `room`'s call in the current format, which matrix-sdk cannot
    /// read, unless that already runs.
    fn watch_call(&self, room: &Room) {
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        self.watch_current_call(room);
        #[cfg(not(any(feature = "livekit", target_family = "wasm")))]
        let _ = room;
    }

    /// Starts the room-call observation over. A new login brings a new client,
    /// so what the last one observed and published is dropped; the watchers
    /// of it are not in the session's task list, so they are stopped here.
    pub(crate) fn reset_call_observation(&self) {
        self.reset_call_watchers();
        let calls = self.calls();
        calls
            .current_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        calls
            .published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        calls
            .blocked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        calls
            .checked_access
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    fn reset_call_watchers(&self) {
        for (_, watcher) in self
            .calls()
            .call_watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
        {
            watcher.stop();
        }
    }

    #[cfg(not(any(feature = "livekit", target_family = "wasm")))]
    fn reset_call_watchers(&self) {}

    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    fn watch_current_call(&self, room: &Room) {
        let mut watchers = self
            .calls()
            .call_watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if watchers
            .get(room.room_id())
            .is_some_and(|watcher| !watcher.is_finished())
        {
            return;
        }
        watchers.remove(room.room_id());
        let room_id = room.room_id().to_owned();
        let core = self.downgrade();
        let room = room.clone();
        let (stop, stopped) = async_channel::bounded(1);
        let task = self.spawn(async move {
            Core::watch_room_call(core, room, stopped).await;
        });
        watchers.insert(room_id, CallWatcher { task, stop });
    }

    /// Sends who joins and leaves `room`'s current-format call into the
    /// core's state, republishing the room every time.
    ///
    /// The observation only runs while the room carries a current-format
    /// membership (#594), as it reads the store on every sync update of the
    /// room. Once a call ends and no live call memberships remain, this task goes back to waiting for the next membership.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    async fn watch_room_call(
        core: crate::service::WeakCore,
        room: Room,
        stop: async_channel::Receiver<()>,
    ) {
        loop {
            if !Self::wait_for_call_membership(&room, &stop).await {
                break;
            }
            // Boxed: every joined room has such a task, and few ever get here.
            if !Box::pin(Self::forward_room_call(&core, &room, &stop)).await {
                break;
            }
        }
    }

    /// Observes an active call in `room` until it ends or `stop` resolves.
    /// Returns `true` when the call ended and the watcher should return to
    /// waiting for the next call, or `false` when the watcher itself stopped.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    async fn forward_room_call(
        core: &crate::service::WeakCore,
        room: &Room,
        stop: &async_channel::Receiver<()>,
    ) -> bool {
        let (sender, receiver) = async_channel::unbounded();
        let (stop_observe, observe_stopped) = async_channel::bounded(1);
        let sticky = room.sticky_events();
        let mut sticky_updates = sticky.subscribe();
        let watch = diddy_call::observe::observe_until(room.clone(), sender, observe_stopped);
        let forward = async {
            let mut members_empty = false;
            let keep_waiting = loop {
                tokio::select! {
                    biased;
                    _ = stop.recv() => break false,
                    received = receiver.recv() => match received {
                        Ok(members) => {
                            let Some(core) = core.upgrade() else {
                                break false;
                            };
                            core.set_current_members(room, &members).await;
                            members_empty = members.is_empty();
                            if call_ended(members_empty, has_call_membership(room)) {
                                break true;
                            }
                        }
                        Err(_) => break false,
                    },
                    update = sticky_updates.recv() => match update {
                        Ok(_) | Err(RecvError::Lagged(_)) => {
                            if call_ended(members_empty, has_call_membership(room)) {
                                break true;
                            }
                        }
                        Err(RecvError::Closed) => break false,
                    },
                }
            };
            stop_observe.close();
            keep_waiting
        };
        let (watched, keep_waiting) = tokio::join!(watch, forward);
        if let Err(err) = watched {
            tracing::warn!("watching the call in {} failed: {err:#}", room.room_id());
        }
        keep_waiting
    }

    /// Waits until `room` carries a current-format call membership, the
    /// MSC4143 event as a sticky event (MSC4354), which is all
    /// [`diddy_call::observe::CallObserver::observe_until`] reads to see a call.
    ///
    /// Subscribes first and looks after, so a membership landing in between
    /// cannot be missed. A lagged receiver only means the map changed;
    /// looking again reads its whole current state. `false` once `stop` fires
    /// or the client goes away and no membership can arrive any more.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    async fn wait_for_call_membership(room: &Room, stop: &async_channel::Receiver<()>) -> bool {
        let sticky = room.sticky_events();
        let mut updates = sticky.subscribe();
        tokio::select! {
            biased;
            _ = stop.recv() => false,
            found = wait_for_membership(|| has_call_membership(room), &mut updates) => found,
        }
    }

    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    async fn set_current_members(&self, room: &Room, members: &[diddy_call::CallMember]) {
        let mut ids: Vec<String> = members
            .iter()
            .map(|member| member.user_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        {
            let mut current = self
                .calls()
                .current_members
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if current.get(room.room_id()) == Some(&ids) {
                return;
            }
            current.insert(room.room_id().to_owned(), ids);
        }
        self.refresh_room_call(room);
        self.refresh_call_access(room).await;
    }
}

/// What to tell about `rooms`, given the rooms where we may not call.
fn current_access(
    rooms: &[OwnedRoomId],
    blocked: &HashMap<OwnedRoomId, CallBlock>,
) -> Vec<(String, Option<CallBlock>)> {
    rooms
        .iter()
        .map(|room| (room.to_string(), blocked.get(room).copied()))
        .collect()
}

/// Bound the pressure on the SQLite pool shared with sync.
const CALL_ACCESS_CONCURRENCY: usize = 8;

fn is_power_levels_event(event_type: &str) -> bool {
    event_type == "m.room.power_levels"
}

/// Skip buffering for single-room updates. No detached tasks can publish a
/// result after the watcher is dropped on logout.
async fn run_access_checks(checks: impl ExactSizeIterator<Item = impl Future<Output = ()>>) {
    if checks.len() <= 1 {
        for check in checks {
            check.await;
        }
        return;
    }
    stream::iter(checks)
        .buffer_unordered(CALL_ACCESS_CONCURRENCY)
        .collect::<()>()
        .await;
}

/// A chat marked as direct with nobody else in it. Calls there ring.
pub(crate) fn is_one_to_one(is_direct: bool, active_members: u64) -> bool {
    is_direct && active_members <= 2
}

/// Why `user` may not join as `plan` says. Power levels the client does not
/// know block nothing: the server decides then.
fn permission_denial<E>(
    levels: &Result<RoomPowerLevels, E>,
    user: &UserId,
    plan: JoinPlan,
) -> Option<CallBlock> {
    levels
        .as_ref()
        .ok()
        .and_then(|levels| call_denial(levels, user, plan))
}

/// Whether joining a call with these `participants` starts it. Our own user's
/// entries do not count: they may be left over from a session that crashed.
fn starts_call(participants: &[String], own_user_id: &str) -> bool {
    participants.iter().all(|user| user == own_user_id)
}

/// How long a join right after the start waits for the memberships of a running call.
#[cfg(any(feature = "livekit", target_family = "wasm"))]
const MEMBERSHIPS_WITHIN: web_time::Duration = web_time::Duration::from_secs(3);

/// How a join goes: the membership format and whether it tells the room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct JoinPlan {
    /// Join in the pre-2026 membership format (room state).
    pub legacy_format: bool,
    /// Ring or notify the others: only when this join starts the call.
    pub announce: bool,
}

/// Picks the format and the announcement for a join.
///
/// * Joining a call that is running uses the format the others are in, or they
///   would not see us, and announces nothing. Answering an invitation is the
///   same; if nobody is seen in the call yet, the invitation has to do.
/// * Starting a call uses the pre-2026 format. Element X and Element Web only
///   ring and show the call (membership in `org.matrix.msc3401.call.member`,
///   notification with `notification_type`) in that format, so a call started
///   in the current one is silent there and cannot be joined from there.
///   Diddy reads both formats, so nothing is lost on our side. Start in the
///   current format again once Element's clients read it (Element X's ruma
///   requires `notification_type`, Element Web reads no `m.rtc.invite` yet).
///   The research is in #21 and #24.
///
/// `answering` is whether the invitation being answered looks like the legacy format.
pub(crate) fn plan_join(
    answering: Option<bool>,
    in_legacy_call: bool,
    in_current_call: bool,
) -> JoinPlan {
    let running = (in_legacy_call || in_current_call).then_some(in_legacy_call);
    JoinPlan {
        legacy_format: running.or(answering).unwrap_or(true),
        announce: running.or(answering).is_none(),
    }
}

/// Whether a sticky event of this type is a current-format call membership,
/// the one signal `wait_for_call_membership` waits for before starting the
/// MatrixRTC observation (#594). The pre-2026 membership is room state
/// matrix-sdk reads by itself and does not appear here.
#[cfg_attr(
    not(any(feature = "livekit", target_family = "wasm")),
    allow(dead_code)
)]
pub(crate) fn is_call_membership(event_type: &str) -> bool {
    diddy_rtc::names::MEMBER.is(event_type)
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
fn has_call_membership(room: &Room) -> bool {
    room.sticky_events()
        .live()
        .iter()
        .any(|event| is_call_membership(&event.key.event_type.to_string()))
}

/// Whether the MatrixRTC observation of a room can close and go back to waiting
/// for a new call membership: nobody is in the call and no live sticky
/// membership remains.
#[cfg_attr(
    not(any(feature = "livekit", target_family = "wasm")),
    allow(dead_code)
)]
fn call_ended(members_empty: bool, has_sticky_membership: bool) -> bool {
    members_empty && !has_sticky_membership
}

/// Waits until `live()` says a call membership is there: once before the
/// first change, then after every change of the sticky map. `updates` yields
/// those changes; lagging only means something changed, and the next `live()`
/// reads the whole current state. Ends `false` once the source closes.
#[cfg_attr(
    not(any(feature = "livekit", target_family = "wasm")),
    allow(dead_code)
)]
async fn wait_for_membership<T: Clone>(
    live: impl Fn() -> bool,
    updates: &mut broadcast::Receiver<T>,
) -> bool {
    loop {
        if live() {
            return true;
        }
        match updates.recv().await {
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return false,
        }
    }
}

/// Matrix IDs of everyone in the room's call, sorted, from the SDK's own
/// reading of the membership events (current and pre-2026 formats).
fn room_call_participants(room: &Room) -> Vec<String> {
    if !room.has_active_room_call() {
        return Vec::new();
    }
    let mut ids: Vec<String> = room
        .active_room_call_participants()
        .iter()
        .map(ToString::to_string)
        .collect();
    ids.sort();
    ids
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
impl Core {
    async fn join_call_inner(&self, room_id: String, audio: CallAudio, video: bool) -> Result<()> {
        let _lifecycle = self.calls().lifecycle.lock().await;
        if let Some(current) = self.calls().current() {
            if current.room_id() == room_id {
                return Ok(());
            }
            self.calls().set_current(None);
            current.leave().await;
        }

        let client = self.client().await?;
        let room_id = matrix_sdk::ruma::RoomId::parse(&room_id)?;
        let room = client.get_room(&room_id).context("unknown room")?;

        let (call_events, receiver) = async_channel::unbounded();
        let events = self.clone();
        self.spawn(async move {
            while let Ok(event) = receiver.recv().await {
                if let CallEvent::Session(session) = &event {
                    let running = session
                        .as_ref()
                        .filter(|session| !matches!(session.status, CallStatus::Ended(_)));
                    events.companion_follows_call(running.map(|session| session.room_id.as_str()));
                    events.phone_role_follows_call(session.as_ref());
                }
                events.emit(CoreEvent::Call(event));
            }
        });

        let devices = self.calls().devices();
        let voice = *self
            .calls()
            .voice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let volumes = self.calls().volumes.lock();
        let volumes = volumes
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let direct = is_one_to_one(
            room.is_direct().await.unwrap_or(false),
            room.active_members_count(),
        );
        let answering = self.begin_joining_call(room.room_id().as_str());
        let own_user = room.own_user_id().to_string();
        let in_legacy_call = !starts_call(&room_call_participants(&room), &own_user);
        let synced = self
            .sync_service()
            .await
            .is_some_and(|sync| sync.room_list_service().state().get() == RoomList::Running);
        if !in_legacy_call && !synced {
            // Sticky events are not stored, so right after a start their absence says nothing.
            let (_keep, stop) = async_channel::bounded(1);
            let come = Self::wait_for_call_membership(&room, &stop);
            let _ = crate::tasks::time::timeout(MEMBERSHIPS_WITHIN, come).await;
        }
        let in_current_call = !in_legacy_call && {
            let members = diddy_call::observe::current_call_members(room.clone())
                .await
                .unwrap_or_default();
            members.iter().any(|member| member.user_id != own_user)
        };
        let plan = plan_join(
            answering.as_ref().map(|invite| invite.legacy_format),
            in_legacy_call,
            in_current_call,
        );
        // Refused here with a reason instead of by the server with a 403.
        let levels = room.power_levels().await;
        let joined = match permission_denial(&levels, room.own_user_id(), plan) {
            Some(denial) => Err(CallFailure::Denied(denial).into()),
            None => {
                session::join(
                    room,
                    JoinOptions {
                        legacy_format: plan.legacy_format,
                        direct,
                        announce: plan.announce,
                        video,
                        input_device: devices.microphone,
                        output_device: devices.speakers,
                        camera_device: devices.camera,
                        audio,
                        voice,
                        volumes,
                        volume: self.calls().volume(),
                        share_system_sound: self.calls().share_system_sound.load(Ordering::Relaxed),
                        verified_devices_only: self.calls_verified_only(),
                    },
                    call_events,
                )
                .await
            }
        };
        match joined {
            Ok(handle) => {
                self.calls()
                    .current_is_legacy
                    .store(plan.legacy_format, Ordering::Relaxed);
                self.calls().set_current(Some(handle));
                self.finish_joining_call();
                Ok(())
            }
            Err(err) => {
                self.finish_joining_call();
                // Clears the "connecting" panel.
                self.emit(CoreEvent::Call(CallEvent::Session(None)));
                Err(err)
            }
        }
    }

    pub(crate) fn is_in_call(&self, room_id: &str) -> bool {
        self.calls()
            .current()
            .is_some_and(|call| call.room_id() == room_id)
    }

    pub(crate) async fn leave_call_inner(&self) {
        // The phone hears of it while we leave.
        self.end_companion();
        {
            let _lifecycle = self.calls().lifecycle.lock().await;
            if let Some(current) = self.calls().current() {
                self.calls().set_current(None);
                current.leave().await;
            }
        }
        self.close_companion().await;
    }

    fn with_call(&self, action: impl FnOnce(&CallHandle) -> Result<()>) -> Result<()> {
        let call = self.calls().current().context(CallFailure::NotInCall)?;
        action(&call)
    }

    async fn play_clip_inner(&self, clip: ClipAudio) -> Result<CoreFuture<()>> {
        let call = self.calls().current().context(CallFailure::NotInCall)?;
        let playing = call.play_clip(clip).await?;
        Ok(Box::pin(async move {
            playing.ended().await;
            Ok(())
        }))
    }

    async fn start_screen_share_inner(&self, source: Option<ShareSource>) -> Result<()> {
        let call = self.calls().current().context(CallFailure::NotInCall)?;
        let smooth = self.calls().share_smooth.load(Ordering::Relaxed);
        call.start_screen_share(source, smooth).await
    }

    async fn set_camera_inner(&self, on: bool) -> Result<()> {
        let call = self.calls().current().context(CallFailure::NotInCall)?;
        call.set_camera(on).await
    }

    /// Asks the system for the camera, whatever the call does meanwhile.
    pub(crate) async fn camera_permission(&self) -> Result<()> {
        session::camera_permission().await
    }

    /// Hands the call "camera on" before returning; permission has to be there.
    pub(crate) fn turn_camera_on(&self) -> CoreFuture<()> {
        match self.calls().current() {
            Some(call) => Box::pin(call.turn_camera(true)),
            None => Box::pin(async { Err(CallFailure::NotInCall.into()) }),
        }
    }

    async fn set_hand_raised_inner(&self, raised: bool) -> Result<()> {
        let call = self.calls().current().context(CallFailure::NotInCall)?;
        call.set_hand_raised(raised).await
    }

    async fn send_reaction_inner(&self, emoji: String) -> Result<()> {
        let call = self.calls().current().context(CallFailure::NotInCall)?;
        call.send_reaction(emoji).await
    }

    async fn switch_device(&self, kind: CallDeviceKind, id: Option<String>) -> Result<()> {
        let Some(call) = self.calls().current() else {
            return Ok(());
        };
        match kind {
            CallDeviceKind::Microphone => call.set_input_device(id).await,
            CallDeviceKind::Speakers => call.set_output_device(id).await,
            // Handed over by the caller, which does not wait under the lock.
            CallDeviceKind::Camera => Ok(()),
        }
    }
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
async fn blocking_audio_devices() -> Result<AudioDevices> {
    #[cfg(target_family = "wasm")]
    return session::list_audio_devices().await;
    #[cfg(not(target_family = "wasm"))]
    crate::tasks::task::spawn_blocking(session::list_audio_devices)
        .await
        .context("listing audio devices failed")?
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
async fn blocking_share_sources() -> Result<Vec<ShareSource>> {
    crate::tasks::task::spawn_blocking(session::list_share_sources)
        .await
        .map_err(crate::tasks::error)
        .context("listing share sources failed")
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
async fn blocking_share_choices() -> Result<Option<Vec<ShareSource>>> {
    crate::tasks::task::spawn_blocking(session::share_choices)
        .await
        .map_err(crate::tasks::error)
        .context("listing what can be shared failed")
}

#[cfg(any(feature = "livekit", target_family = "wasm"))]
async fn blocking_share_preview(source: ShareSource) -> Result<Option<VideoFrame>> {
    crate::tasks::task::spawn_blocking(move || session::share_preview(&source))
        .await
        .map_err(crate::tasks::error)
        .context("taking a picture of the screen failed")
}

/// Stands in for the call handle so the commands above compile either way.
#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
struct CallHandle;

#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
impl CallHandle {
    fn set_muted(&self, _muted: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    fn set_deafened(&self, _deafened: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    fn stop_clip(&self) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    fn stop_screen_share(&self) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    fn watch_screen_share(&self, _member_id: String, _watch: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    fn set_participant_volume(
        &self,
        _member_id: String,
        _screen_share: bool,
        _volume: f32,
    ) -> Result<()> {
        bail!(UNSUPPORTED)
    }
}

#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
const UNSUPPORTED: CallFailure = CallFailure::Unsupported;

#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
impl Core {
    async fn join_call_inner(&self, _room: String, _audio: CallAudio, _video: bool) -> Result<()> {
        warn!("{UNSUPPORTED}");
        bail!(UNSUPPORTED)
    }

    pub(crate) async fn leave_call_inner(&self) {
        debug!("no call to leave in a build without call support");
    }

    pub(crate) fn is_in_call(&self, _room_id: &str) -> bool {
        false
    }

    fn with_call(&self, _action: impl FnOnce(&CallHandle) -> Result<()>) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    async fn play_clip_inner(&self, _clip: ClipAudio) -> Result<CoreFuture<()>> {
        bail!(UNSUPPORTED)
    }

    async fn start_screen_share_inner(&self, _source: Option<ShareSource>) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    async fn set_camera_inner(&self, _on: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    pub(crate) async fn camera_permission(&self) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    pub(crate) fn turn_camera_on(&self) -> CoreFuture<()> {
        Box::pin(async { bail!(UNSUPPORTED) })
    }

    async fn set_hand_raised_inner(&self, _raised: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    async fn send_reaction_inner(&self, _emoji: String) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    async fn switch_device(&self, _kind: CallDeviceKind, _id: Option<String>) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
async fn blocking_audio_devices() -> Result<AudioDevices> {
    Ok(AudioDevices::default())
}

#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
async fn blocking_share_sources() -> Result<Vec<ShareSource>> {
    Ok(Vec::new())
}

#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
async fn blocking_share_choices() -> Result<Option<Vec<ShareSource>>> {
    Ok(None)
}

#[cfg(not(any(feature = "livekit", target_family = "wasm")))]
async fn blocking_share_preview(_source: ShareSource) -> Result<Option<VideoFrame>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelling_the_batch_drops_in_flight_access_checks() {
        let permits = tokio::sync::Semaphore::new(CALL_ACCESS_CONCURRENCY);
        {
            let checks = (0..CALL_ACCESS_CONCURRENCY + 1).map(|_| async {
                let _permit = permits.acquire().await.unwrap();
                std::future::pending::<()>().await;
            });
            let batch = std::pin::pin!(run_access_checks(checks));
            assert!(futures_util::poll!(batch).is_pending());
            assert_eq!(permits.available_permits(), 0);
        }
        assert_eq!(permits.available_permits(), CALL_ACCESS_CONCURRENCY);
    }

    #[test]
    fn a_batch_tells_the_access_as_it_is_when_published() {
        let room = |id: &str| OwnedRoomId::try_from(id).unwrap();
        let (a, b) = (room("!a:example.org"), room("!b:example.org"));
        // `a` was blocked when the batch checked it, and allowed again since.
        let blocked = HashMap::from([(b.clone(), CallBlock::Join)]);
        assert_eq!(
            current_access(&[a.clone(), b.clone()], &blocked),
            [
                (a.to_string(), None),
                (b.to_string(), Some(CallBlock::Join))
            ]
        );
    }

    #[tokio::test]
    async fn access_checks_overlap_within_the_limit_and_finish_before_returning() {
        use std::cell::Cell;

        for count in [0, 1, CALL_ACCESS_CONCURRENCY * 2 + 1] {
            let active = Cell::new(0);
            let peak = Cell::new(0);
            let finished = Cell::new(0);
            run_access_checks((0..count).map(|_| async {
                active.set(active.get() + 1);
                peak.set(peak.get().max(active.get()));
                tokio::task::yield_now().await;
                active.set(active.get() - 1);
                finished.set(finished.get() + 1);
            }))
            .await;
            assert_eq!(peak.get(), count.min(CALL_ACCESS_CONCURRENCY));
            assert_eq!(finished.get(), count);
        }
    }

    #[test]
    fn only_a_direct_chat_of_two_is_one_to_one() {
        assert!(is_one_to_one(true, 2));
        assert!(!is_one_to_one(true, 3));
        assert!(!is_one_to_one(false, 2));
    }

    #[test]
    fn a_call_is_started_when_nobody_else_is_in_it() {
        let me = "@me:example.org";
        assert!(starts_call(&[], me));
        assert!(starts_call(&[me.into()], me));
        assert!(!starts_call(&[me.into(), "@bob:example.org".into()], me));
    }

    #[test]
    fn starting_a_call_uses_the_format_element_understands_and_announces() {
        assert_eq!(
            plan_join(None, false, false),
            JoinPlan {
                legacy_format: true,
                announce: true
            }
        );
    }

    #[test]
    fn joining_a_running_call_follows_its_format_and_says_nothing() {
        let quiet = |legacy_format| JoinPlan {
            legacy_format,
            announce: false,
        };
        assert_eq!(plan_join(None, true, false), quiet(true));
        assert_eq!(plan_join(None, false, true), quiet(false));
    }

    #[test]
    fn answering_follows_who_is_in_the_call_and_else_the_invitation() {
        let quiet = |legacy_format| JoinPlan {
            legacy_format,
            announce: false,
        };
        assert_eq!(plan_join(Some(true), false, false), quiet(true));
        assert_eq!(plan_join(Some(false), false, false), quiet(false));
        // Clients write the same invitation for both formats.
        assert_eq!(plan_join(Some(true), false, true), quiet(false));
        assert_eq!(plan_join(Some(false), true, false), quiet(true));
    }

    #[test]
    fn both_membership_spellings_are_a_call_and_nothing_else_is() {
        assert!(is_call_membership("m.rtc.member"));
        assert!(is_call_membership("org.matrix.msc4143.rtc.member"));
        // The spelling the call SDK sends is one of them, whichever it is.
        assert!(is_call_membership(diddy_call::event_types::member()));
        // The pre-2026 membership is room state matrix-sdk reads itself.
        assert!(!is_call_membership(diddy_call::event_types::LEGACY_MEMBER));
        assert!(!is_call_membership("org.matrix.msc3401.call.member"));
        assert!(!is_call_membership("m.room.message"));
        assert!(!is_call_membership(""));
    }

    #[tokio::test]
    async fn the_membership_gate_passes_on_a_live_membership_only() {
        // A membership already live passes at once, before any change.
        let (_sender, mut receiver) = tokio::sync::broadcast::channel::<()>(1);
        assert!(wait_for_membership(|| true, &mut receiver).await);

        // While none is live, changes and lagging behind keep it waiting.
        let live = std::sync::Arc::new(AtomicBool::new(false));
        let (sender, mut receiver) = tokio::sync::broadcast::channel::<()>(2);
        let gate_live = std::sync::Arc::clone(&live);
        let gate = tokio::spawn(async move {
            wait_for_membership(move || gate_live.load(Ordering::Relaxed), &mut receiver).await
        });
        sender.send(()).unwrap();
        for _ in 0..4 {
            // More changes than the channel keeps: the receiver lags.
            sender.send(()).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !gate.is_finished(),
            "a change without a membership passes nothing"
        );

        // The membership arrives: the gate passes.
        live.store(true, Ordering::Relaxed);
        sender.send(()).unwrap();
        assert!(gate.await.unwrap());
    }

    #[tokio::test]
    async fn the_membership_gate_ends_when_the_source_closes() {
        let (sender, mut receiver) = tokio::sync::broadcast::channel::<()>(1);
        drop(sender);
        assert!(!wait_for_membership(|| false, &mut receiver).await);
    }

    #[test]
    fn observation_ends_only_when_no_members_and_no_sticky_membership_remain() {
        assert!(call_ended(true, false));
        assert!(!call_ended(true, true));
        assert!(!call_ended(false, false));
        assert!(!call_ended(false, true));
    }
}
