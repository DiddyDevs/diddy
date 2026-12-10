//! Group calls (MatrixRTC over LiveKit): the commands the UI uses and the
//! indicator of which rooms have a call running. Calls others invite us to are
//! in `incoming_call_service.rs`.
//!
//! The protocol and media work is in `diddy-call` on top of Element's
//! MatrixRTC SDK; this module only connects it to the logged-in client and the
//! event channel.

use std::sync::Mutex as StdMutex;

#[cfg(feature = "livekit")]
use anyhow::Context as _;
use anyhow::Result;
#[cfg(not(feature = "livekit"))]
use anyhow::bail;
use diddy_audio::ClipId;
use diddy_call::{AudioDevices, CallEvent, MediaDevice, ShareSource};
use matrix_sdk::ruma::OwnedRoomId;
use matrix_sdk::{Client, Room};
use std::collections::HashMap;
use tokio::sync::broadcast::error::RecvError;
#[cfg(not(feature = "livekit"))]
use tracing::{debug, warn};

use crate::events::CoreEvent;
use crate::incoming_call_service::IncomingCalls;
use crate::service::{Core, CoreFuture};
use crate::settings::{CallDeviceKind, CallDevicePreferences};

#[cfg(feature = "livekit")]
use diddy_call::session::{self, CallHandle, JoinOptions};

/// Call state owned by [`Core`].
#[derive(Default)]
pub(crate) struct Calls {
    /// Serialises joining and leaving, which take a while.
    #[cfg(feature = "livekit")]
    lifecycle: tokio::sync::Mutex<()>,
    /// The running call, readable while another join is still in flight.
    #[cfg(feature = "livekit")]
    current: StdMutex<Option<CallHandle>>,
    devices: StdMutex<CallDevicePreferences>,
    pub(crate) incoming: IncomingCalls,
}

/// Installs the process-wide rustls provider. The tree contains both `ring`
/// (LiveKit) and `aws-lc-rs` (matrix-sdk), so rustls cannot choose by itself and
/// would panic on the first TLS connection. Harmless if already installed.
pub(crate) fn install_tls_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[cfg(feature = "livekit")]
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

#[cfg(feature = "livekit")]
impl Calls {
    fn devices(&self) -> CallDevicePreferences {
        self.devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Core {
    /// Leaves the call if it is the one in `room_id`, e.g. before leaving
    /// that room.
    pub(crate) async fn leave_call_in(&self, room_id: &str) {
        #[cfg(feature = "livekit")]
        if self
            .calls()
            .current()
            .is_some_and(|call| call.room_id() == room_id)
        {
            self.leave_call_inner().await;
        }
        // Without call support there is never a call to leave.
        #[cfg(not(feature = "livekit"))]
        let _ = room_id;
    }

    /// Joins the call in `room_id`, starting it if nobody is in it and leaving
    /// the current call first. Starting one rings or notifies the others; if
    /// the room is calling us, this answers. Progress arrives as
    /// [`CallEvent::Session`]; the future resolves once the call is up, or
    /// fails with a message fit for the user.
    pub fn join_call(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.join_call_inner(room_id).await })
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

    pub fn set_call_muted(&self, muted: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.with_call(|call| call.set_muted(muted)) })
    }

    /// Deafening silences everybody locally.
    pub fn set_call_deafened(&self, deafened: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.with_call(|call| call.set_deafened(deafened)) })
    }

    /// Plays a profile soundboard clip in the specified active call.
    pub fn play_call_soundboard(
        &self,
        room_id: String,
        clip: ClipId,
        local_volume: u8,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.play_call_soundboard_inner(room_id, clip, local_volume)
                .await
        })
    }

    /// Shares `source`, or the default screen (on Wayland the one chosen in
    /// the desktop portal) when `None`.
    pub fn start_call_screen_share(&self, source: Option<ShareSource>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.start_screen_share_inner(source).await })
    }

    pub fn stop_call_screen_share(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.with_call(|call| call.stop_screen_share()) })
    }

    pub fn set_call_camera(&self, on: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.set_camera_inner(on).await })
    }

    /// Loads the saved device preferences before calls can be started.
    pub fn initialize_call_devices(&self, preferences: CallDevicePreferences) {
        *self
            .calls()
            .devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = preferences;
    }

    /// Switches the microphone, now and for later calls (`None`: default).
    pub fn set_call_input_device(&self, name: Option<String>) -> CoreFuture<()> {
        self.set_call_device(CallDeviceKind::Microphone, name)
    }

    /// Switches the speakers, now and for later calls (`None`: default).
    pub fn set_call_output_device(&self, name: Option<String>) -> CoreFuture<()> {
        self.set_call_device(CallDeviceKind::Speakers, name)
    }

    /// Switches devices in the active call before changing the preference.
    /// Selecting a camera while video is off never opens it.
    pub fn set_call_device(&self, kind: CallDeviceKind, id: Option<String>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            #[cfg(feature = "livekit")]
            let _lifecycle = core.calls().lifecycle.lock().await;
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
            #[cfg(feature = "livekit")]
            {
                session::list_camera_devices().await
            }
            #[cfg(not(feature = "livekit"))]
            {
                Ok(Vec::new())
            }
        })
    }

    /// Screens and windows that can be shared.
    pub fn call_share_sources(&self) -> CoreFuture<Vec<ShareSource>> {
        self.run(async move { blocking_share_sources().await })
    }

    /// Publishes which rooms have a call and who is in it.
    pub(crate) async fn watch_room_calls(self, client: Client) {
        let mut updates = client.subscribe_to_all_room_updates();
        let mut known = HashMap::new();
        loop {
            match updates.recv().await {
                Ok(update) => {
                    // A room we left cannot be calling us any more.
                    for room_id in update.left.keys() {
                        self.dismiss_incoming_call(room_id.as_str());
                    }
                    for room_id in update.joined.keys() {
                        if let Some(room) = client.get_room(room_id) {
                            self.refresh_room_call(&room, &mut known);
                        }
                    }
                    for room_id in update.left.keys() {
                        self.clear_room_call(room_id, &mut known);
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    let left: Vec<_> = known
                        .keys()
                        .filter(|id| {
                            client
                                .get_room(id)
                                .is_none_or(|room| room.state() != matrix_sdk::RoomState::Joined)
                        })
                        .cloned()
                        .collect();
                    for room_id in left {
                        self.clear_room_call(&room_id, &mut known);
                    }
                    for room in client.joined_rooms() {
                        self.refresh_room_call(&room, &mut known);
                    }
                }
                Err(RecvError::Closed) => break,
            }
        }
    }

    fn refresh_room_call(&self, room: &Room, known: &mut HashMap<OwnedRoomId, Vec<String>>) {
        let participants = room_call_participants(room);
        let previous = known.get(room.room_id());
        if previous == Some(&participants) || (previous.is_none() && participants.is_empty()) {
            return;
        }
        if participants.is_empty() {
            self.clear_room_call(room.room_id(), known);
            return;
        }
        known.insert(room.room_id().to_owned(), participants.clone());
        self.emit(CoreEvent::Call(CallEvent::RoomCall {
            room_id: room.room_id().to_string(),
            participants,
        }));
        self.follow_legacy_call_members(room);
    }

    fn clear_room_call(
        &self,
        room_id: &matrix_sdk::ruma::RoomId,
        known: &mut HashMap<OwnedRoomId, Vec<String>>,
    ) {
        if known.remove(room_id).is_some() {
            self.emit(CoreEvent::Call(CallEvent::RoomCall {
                room_id: room_id.to_string(),
                participants: Vec::new(),
            }));
        }
    }
}

/// A chat marked as direct with nobody else in it. Calls there ring.
pub(crate) fn is_one_to_one(is_direct: bool, active_members: u64) -> bool {
    is_direct && active_members <= 2
}

/// Whether joining a call with these `participants` starts it. Our own user's
/// entries do not count: they may be left over from a session that crashed.
#[cfg_attr(not(feature = "livekit"), allow(dead_code))]
fn starts_call(participants: &[String], own_user_id: &str) -> bool {
    participants.iter().all(|user| user == own_user_id)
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

#[cfg(feature = "livekit")]
impl Core {
    async fn join_call_inner(&self, room_id: String) -> Result<()> {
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
                events.emit(CoreEvent::Call(event));
            }
        });

        let devices = self.calls().devices();
        let direct = is_one_to_one(
            room.is_direct().await.unwrap_or(false),
            room.active_members_count(),
        );
        let answering = self.begin_joining_call(room.room_id().as_str());
        // matrix-sdk only lists calls in the legacy format; the MatrixRTC SDK
        // notices the others itself and then announces nothing.
        let legacy_call = !starts_call(&room_call_participants(&room), room.own_user_id().as_str());
        let announce = answering.is_none() && !legacy_call;
        // Join in the format the others are in, or they would not see us.
        let legacy_format = answering.map_or(legacy_call, |invite| invite.legacy_format);
        let joined = session::join(
            room,
            JoinOptions {
                legacy_format,
                direct,
                announce,
                input_device: devices.microphone,
                output_device: devices.speakers,
                camera_device: devices.camera,
            },
            call_events,
        )
        .await;
        match joined {
            Ok(handle) => {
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
        let _lifecycle = self.calls().lifecycle.lock().await;
        if let Some(current) = self.calls().current() {
            self.calls().set_current(None);
            current.leave().await;
        }
    }

    fn with_call(&self, action: impl FnOnce(&CallHandle) -> Result<()>) -> Result<()> {
        let call = self.calls().current().context("You are not in a call.")?;
        action(&call)
    }

    async fn play_call_soundboard_inner(
        &self,
        room_id: String,
        clip: ClipId,
        local_volume: u8,
    ) -> Result<()> {
        let call = self
            .calls()
            .current()
            .filter(|call| call.room_id() == room_id)
            .context("You are not in this call.")?;
        let library = diddy_audio::Soundboard::new(self.data_dir());
        let (pcm, volume) =
            tokio::task::spawn_blocking(move || library.decode_for_call(clip)).await??;
        call.play_soundboard(
            &pcm.samples,
            pcm.channels,
            pcm.sample_rate,
            volume,
            local_volume,
        )
        .await
    }

    async fn start_screen_share_inner(&self, source: Option<ShareSource>) -> Result<()> {
        let call = self.calls().current().context("You are not in a call.")?;
        call.start_screen_share(source).await
    }

    async fn set_camera_inner(&self, on: bool) -> Result<()> {
        let call = self.calls().current().context("You are not in a call.")?;
        call.set_camera(on).await
    }

    async fn switch_device(&self, kind: CallDeviceKind, id: Option<String>) -> Result<()> {
        let Some(call) = self.calls().current() else {
            return Ok(());
        };
        match kind {
            CallDeviceKind::Microphone => call.set_input_device(id).await,
            CallDeviceKind::Speakers => call.set_output_device(id).await,
            CallDeviceKind::Camera => call.set_camera_device(id).await,
        }
    }
}

#[cfg(feature = "livekit")]
async fn blocking_audio_devices() -> Result<AudioDevices> {
    tokio::task::spawn_blocking(session::list_audio_devices)
        .await
        .context("listing audio devices failed")?
}

#[cfg(feature = "livekit")]
async fn blocking_share_sources() -> Result<Vec<ShareSource>> {
    tokio::task::spawn_blocking(session::list_share_sources)
        .await
        .context("listing share sources failed")
}

/// Stands in for the call handle so the commands above compile either way.
#[cfg(not(feature = "livekit"))]
struct CallHandle;

#[cfg(not(feature = "livekit"))]
impl CallHandle {
    fn set_muted(&self, _muted: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    fn set_deafened(&self, _deafened: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    fn stop_screen_share(&self) -> Result<()> {
        bail!(UNSUPPORTED)
    }
}

#[cfg(not(feature = "livekit"))]
const UNSUPPORTED: &str = "This build of Diddy was made without call support.";

#[cfg(not(feature = "livekit"))]
impl Core {
    async fn join_call_inner(&self, _room_id: String) -> Result<()> {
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

    async fn play_call_soundboard_inner(
        &self,
        _room_id: String,
        _clip: ClipId,
        _local_volume: u8,
    ) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    async fn start_screen_share_inner(&self, _source: Option<ShareSource>) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    async fn set_camera_inner(&self, _on: bool) -> Result<()> {
        bail!(UNSUPPORTED)
    }

    async fn switch_device(&self, _kind: CallDeviceKind, _id: Option<String>) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(feature = "livekit"))]
async fn blocking_audio_devices() -> Result<AudioDevices> {
    Ok(AudioDevices::default())
}

#[cfg(not(feature = "livekit"))]
async fn blocking_share_sources() -> Result<Vec<ShareSource>> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
