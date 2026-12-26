//! MatrixRTC signalling stays on the account's existing SDK session. The
//! browser owns WebRTC and its devices, and supplies frames on GPUI demand.
#![allow(clippy::arc_with_non_send_sync)]
mod transport;
use crate::{
    CallBlock, CallFailure,
    model::{self, LocalFlags},
    reactions::{self, Reactions},
    view::*,
};
use anyhow::{Context, Result, anyhow};
use matrix_rtc_call::{CallJoinOptions, RtcCall, RtcClient};
use matrix_rtc_call_sdk::{
    AttachOptions, CallEvent as SdkEvent, MediaAttachment, attach_media, livekit_flows,
};
use matrix_rtc_core::{
    IdentitySubject, MatrixBackend, RoomOptions, SlotEncryption, SlotState,
    compat::MembershipFormat,
};
use matrix_rtc_matrix_sdk::{MediaKeyTrust, SdkMatrixBackend};
use matrix_rtc_transport::{TransportConnection, keys::MediaKeyHandler, livekit::identity_mapper};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::oneshot;
use tracing::debug;
use transport::{JsFrameKeyRing, JsMediaTransport};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_time::{Duration, Instant};

mod soundboard {
    use crate::pcm::{Resampler, SAMPLE_RATE, downmix};
    include!("../session/clip.rs");
}
pub struct ClipPlaying(oneshot::Receiver<()>);
impl ClipPlaying {
    pub async fn ended(self) {
        let _ = self.0.await;
    }
}
include!("../session/control.rs");

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_name = diddyMedia)]
    async fn media(action: &str, data: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = diddyFrame)]
    fn frame(member: &str, screen: bool, width: u32, height: u32) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = diddyClip)]
    fn clip(samples: &[f32], gain: f32) -> Result<js_sys::Promise, JsValue>;
}
fn failure(error: JsValue) -> anyhow::Error {
    anyhow!(
        "{}",
        error
            .as_string()
            .unwrap_or_else(|| "Browser media unavailable".into())
    )
}
async fn command(name: &str, data: Value) -> Result<JsValue> {
    media(name, &data.to_string()).await.map_err(failure)
}
async fn devices(kind: &str) -> Result<Vec<MediaDevice>> {
    let list = command("devices", json!(kind)).await?;
    let pairs: Vec<(String, String)> =
        serde_wasm_bindgen::from_value(list).map_err(|_| anyhow!("Cannot list devices"))?;
    Ok(pairs
        .into_iter()
        .map(|(id, name)| MediaDevice { id, name })
        .collect())
}
pub async fn list_audio_devices() -> Result<AudioDevices> {
    Ok(AudioDevices {
        inputs: devices("audioinput").await?,
        outputs: devices("audiooutput").await?,
    })
}
pub async fn list_camera_devices() -> Result<Vec<MediaDevice>> {
    devices("videoinput").await
}
pub fn list_share_sources() -> Vec<ShareSource> {
    Vec::new()
}

fn voice(settings: VoiceSettings) -> Value {
    let config = settings.processing();
    json!({"echoCancellation":config.echo_cancellation,"autoGainControl":config.gain_control,"noiseSuppression":settings.suppresses_noise()})
}

pub async fn join(
    room: matrix_sdk::Room,
    options: JoinOptions,
    events: EventSink,
) -> Result<CallHandle> {
    let room_id = room.room_id().to_string();
    let format = if options.legacy_format {
        MembershipFormat::RoomState
    } else {
        MembershipFormat::Msc
    };
    let _ = events.try_send(CallEvent::Session(Some(connecting_view(
        &room_id,
        options.direct,
        options.audio,
    ))));
    ensure_slot(&room, format).await?;
    matrix_rtc_matrix_sdk::set_media_key_trust(if options.verified_devices_only {
        MediaKeyTrust::VerifiedOnly
    } else {
        MediaKeyTrust::AllDevices
    });
    let verified = match room.client().encryption().verification_state().get() {
        matrix_sdk::encryption::VerificationState::Verified => Some(true),
        matrix_sdk::encryption::VerificationState::Unverified => Some(false),
        _ => None,
    };
    let backend = Arc::new(SdkMatrixBackend::new(room.client()));
    let client = RtcClient::new(backend.clone());
    let rtc = client.room(room_id.clone(), RoomOptions { format }).await?;
    rtc.seeded().await;
    let joined = rtc
        .join_call(CallJoinOptions {
            join: matrix_rtc_call::JoinOptions {
                slot_id: SLOT_ID.into(),
                ..matrix_rtc_call::JoinOptions::application(APPLICATION)
            },
            kind: model::call_kind(options.direct, options.announce, options.video),
            intent: None,
            reactions: None,
        })
        .await;
    let call = match joined {
        Ok(call) => call,
        Err(e) => {
            rtc.close().await;
            return Err(e.into());
        }
    };
    let mut state = State::new(options);
    let attached = async {
        let delegate = command("start", state.config()).await?;
        let handler = Arc::new(MediaKeyHandler::with_ring(Arc::new(JsFrameKeyRing::new(
            delegate.clone(),
            256,
        ))));
        let transport = Arc::new(JsMediaTransport::new(
            delegate,
            backend.clone(),
            identity_mapper(),
            livekit_flows(&call, backend.as_ref(), false).await,
        ));
        let media = attach_media(
            &call,
            transport,
            handler.clone(),
            AttachOptions {
                own_user_id: backend.own_user_id(),
                own_device_id: backend.own_device_id(),
                identity_mapper: identity_mapper(),
                stability: Default::default(),
                own_reconnect_budget: matrix_rtc_transport::pool::OWN_RECONNECT_BUDGET,
                sfu_fallback: false,
            },
        )
        .await?;
        let own = media.own_connection.as_ref().context("No LiveKit focus")?;
        command("publish", json!(own.connection_key())).await?;
        Ok::<_, anyhow::Error>((media, handler))
    }
    .await;
    let (
        MediaAttachment {
            engine,
            own_connection,
            own_identity,
            events: mut sdk_events,
        },
        handler,
    ) = match attached {
        Ok(parts) => parts,
        Err(error) => {
            let _ = command("stop", Value::Null).await;
            matrix_rtc_matrix_sdk::forget_rtc_transports();
            let _ = call.leave(Default::default()).await;
            rtc.close().await;
            return Err(error);
        }
    };
    let (commands, rx) = async_channel::unbounded();
    let handle = CallHandle {
        room_id: room_id.clone(),
        commands,
    };
    spawn_local(async move {
        let mut status = call.subscribe_status();
        let mut participants = engine.subscribe_participants();
        let mut members = call.subscribe_memberships().await;
        let encrypted = call.encrypts_media().await;
        let mut leaving = None;
        let mut next_frame = Instant::now();
        'session: loop {
            let current = status.borrow_and_update().clone();
            let roster = participants.borrow_and_update().clone();
            let mut ids = HashMap::new();
            for member in members.borrow_and_update().iter() {
                let Some(identity) = identity_mapper()(&IdentitySubject {
                    user_id: &member.sender,
                    device_id: member.origin.sender_device_id(),
                    member_id: &member.member_id,
                    transports: &member.transports,
                }) else {
                    continue;
                };
                ids.insert(
                    member.member_id.clone(),
                    identity.candidates().map(str::to_owned).collect::<Vec<_>>(),
                );
            }
            ids.insert(call.member_id().to_owned(), vec![own_identity.clone()]);
            let _ = command("roster", json!(ids)).await;
            state.reactions.expire(Instant::now());
            let flags = command("flags", Value::Null)
                .await
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or_default() as u8;
            let mut view = model::session_view(model::SessionInputs {
                room_id: &room_id,
                status: &current,
                local: &state.local,
                capturing: model::Capturing {
                    camera: flags & 4 != 0,
                    screen: flags & 8 != 0,
                },
                participants: &roster,
                speaking: &state.speaking,
                video: Vec::new(),
                encrypted,
                keyed: &state.keyed,
                refused: &state.refused,
                verified_only: state.options.verified_devices_only,
                reactions: &state.reactions,
            });
            view.direct = state.options.direct;
            view.missing_keys = if encrypted {
                model::missing_keys(&roster, &state.keyed)
            } else {
                0
            };
            view.unverified_device = model::unverified_device_hint(
                encrypted,
                state.options.verified_devices_only,
                verified,
            );
            view.notice = model::key_trust_notice(state.options.verified_devices_only, verified);
            if flags & 1 != 0 {
                view.mic_problem = Some(MicProblem::Denied);
            }
            if flags & 2 != 0 {
                view.system_sound = SystemSoundState::Sharing;
            } else if flags & 8 != 0 && state.options.share_system_sound {
                view.system_sound = SystemSoundState::Failed {
                    why: "No shared audio track. Share again and select a tab or screen with audio enabled.".into(),
                    failure: None,
                };
            }
            state.streams(&mut view);
            let ended = matches!(view.status, CallStatus::Ended(_));
            if events.try_send(CallEvent::Session(Some(view))).is_err() || ended {
                break;
            }
            loop {
                let now = Instant::now();
                if now >= next_frame {
                    state.frames();
                    next_frame =
                        now + Duration::from_millis(if state.video.is_empty() { 250 } else { 50 });
                }
                tokio::select! {
                    cmd=rx.recv()=>match cmd {
                        Ok(Command::Leave(done))=>{leaving=Some(done);break},
                        Ok(cmd)=>state.apply(&call,cmd).await,
                        Err(_)=>break 'session,
                    },
                    event=sdk_events.recv()=>match event{
                        Ok(event)=>state.event(event),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>{},
                        Err(_)=>break 'session,
                    },
                    r=status.changed()=>if r.is_err(){break 'session},
                    r=participants.changed()=>if r.is_err(){break 'session},
                    r=members.changed()=>if r.is_err(){break 'session},
                    _=matrix_sdk_common::sleep::sleep(next_frame.saturating_duration_since(Instant::now()))=>{
                        let latest=command("flags",Value::Null).await.ok().and_then(|v|v.as_f64()).unwrap_or_default() as u8;
                        if latest==flags && state.reactions.next_change().is_none_or(|at|at>Instant::now()){continue}
                    }
                }
                // A new snapshot is due.
                break;
            }
            if leaving.is_some() || rx.is_closed() || status.has_changed().is_err() {
                break;
            }
        }
        rx.close();
        let _ = command("stop", Value::Null).await;
        engine.shutdown().await;
        if let Some(connection) = own_connection {
            let _ = connection.close().await;
        }
        drop(handler);
        let _ = call.leave(Default::default()).await;
        rtc.close().await;
        if let Some(done) = leaving {
            let _ = events.try_send(CallEvent::Session(None));
            let _ = done.send(());
        }
    });
    Ok(handle)
}

#[derive(Default)]
struct State {
    options: JoinOptions,
    local: LocalFlags,
    mask: CallAudio,
    keyed: HashSet<String>,
    refused: HashMap<String, matrix_rtc_core::KeyRejection>,
    speaking: HashSet<String>,
    reactions: Reactions,
    watching: HashSet<String>,
    video: Vec<VideoStream>,
    levels: HashMap<(String, bool), f32>,
}
impl State {
    fn new(options: JoinOptions) -> Self {
        Self {
            local: LocalFlags {
                muted: options.audio.muted,
                deafened: options.audio.deafened,
            },
            options,
            ..Default::default()
        }
    }
    fn config(&self) -> Value {
        let audio = effective_audio(&self.local, self.mask);
        let o = &self.options;
        json!({"muted":audio.muted,"deafened":audio.deafened,"volume":o.volume,"input":o.input_device,"output":o.output_device,"camera":o.camera_device,"voice":voice(o.voice),"system":o.share_system_sound})
    }
    async fn apply(&mut self, call: &RtcCall<SdkMatrixBackend>, cmd: Command) {
        use Command::*;
        match cmd {
            AgentAudio(mask) => self.mask = mask,
            SetMuted(on) => self.local.muted = on,
            SetDeafened(on) => self.local.deafened = on,
            SetVoice(v) => self.options.voice = v,
            SetVolumes(v) => self.options.volumes = v,
            SetCallVolume(v) => self.options.volume = v,
            SetVolume {
                member,
                screen_share,
                volume,
            } => {
                self.levels.insert((member, screen_share), volume);
            }
            ScreenShare {
                source,
                smooth,
                reply,
            } => {
                let _ = source;
                spawn_local(async move {
                    let _ = reply.send(
                        command("share", json!(if smooth { 30 } else { 15 }))
                            .await
                            .map(drop),
                    );
                });
            }
            StopScreenShare => {
                let _ = command("share", json!(0)).await;
            }
            ShareSystemSound(on) => self.options.share_system_sound = on,
            WatchShare { member, watch } => {
                if watch {
                    self.watching.insert(member);
                } else {
                    self.watching.remove(&member);
                }
            }
            InputDevice { id, reply } => {
                let result = command("input", json!(id)).await;
                if result.is_ok() {
                    self.options.input_device = id;
                }
                let _ = reply.send(result.map(drop));
            }
            OutputDevice { id, reply } => {
                let result = command("output", json!(id)).await;
                if result.is_ok() {
                    self.options.output_device = id;
                }
                let _ = reply.send(result.map(drop));
            }
            CameraDevice { id, reply } => {
                let result = command("cameraDevice", json!(id)).await;
                if result.is_ok() {
                    self.options.camera_device = id;
                }
                let _ = reply.send(result.map(drop));
            }
            Camera { on, reply } => {
                spawn_local(async move {
                    let _ = reply.send(command("camera", json!(on)).await.map(drop));
                });
            }
            PlayClip {
                samples,
                local_gain,
                reply,
            } => {
                let _ = reply.send(clip(&samples, local_gain).map_err(failure).map(|playing| {
                    let (tx, rx) = oneshot::channel();
                    spawn_local(async move {
                        let _ = JsFuture::from(playing).await;
                        drop(tx);
                    });
                    ClipPlaying(rx)
                }));
            }
            StopClip => {
                let _ = command("stopClip", Value::Null).await;
            }
            Hand { raised, reply } => {
                let result = if raised {
                    call.raise_hand().await
                } else {
                    call.lower_hand().await
                };
                let _ = reply.send(result.map_err(Into::into));
            }
            React { emoji, reply } => {
                let _ = reply.send(
                    call.send_reaction(&emoji, reactions::reaction_name(&emoji))
                        .await
                        .map(drop)
                        .map_err(Into::into),
                );
            }
            Leave(_) => return,
        }
        let _ = command("config", self.config()).await;
    }
    fn streams(&mut self, view: &mut CallSessionView) {
        self.watching.retain(|id| {
            view.participants
                .iter()
                .any(|p| &p.member_id == id && p.screen_sharing)
        });
        view.watching = self.watching.clone();
        let mut levels = Vec::new();
        for p in &view.participants {
            let level = |screen| {
                self.levels
                    .get(&(p.member_id.clone(), screen))
                    .or_else(|| self.options.volumes.get(&(p.user_id.clone(), screen)))
                    .copied()
                    .unwrap_or(1.)
            };
            levels.push((
                &p.member_id,
                level(false),
                if self.watching.contains(&p.member_id) {
                    level(true)
                } else {
                    0.
                },
            ));
            for (source, on) in [
                (VideoSource::Camera, p.camera_on),
                (
                    VideoSource::ScreenShare,
                    p.screen_sharing && (p.is_local || self.watching.contains(&p.member_id)),
                ),
            ] {
                if on {
                    let slot = self
                        .video
                        .iter()
                        .find(|v| v.source == source && v.member_id == p.member_id)
                        .map(|v| v.slot.clone())
                        .unwrap_or_default();
                    view.video.push(VideoStream {
                        member_id: p.member_id.clone(),
                        user_id: p.user_id.clone(),
                        slot,
                        source,
                        is_local: p.is_local,
                    });
                }
            }
        }
        self.video = view.video.clone();
        let _ = set_levels(&json!(levels).to_string());
    }
    fn frames(&self) {
        for stream in &self.video {
            let Some(request) = stream.slot.request_waiting() else {
                continue;
            };
            let Ok(value) = frame(
                &stream.member_id,
                stream.source == VideoSource::ScreenShare,
                request.drawn.width,
                request.drawn.height,
            ) else {
                continue;
            };
            if value.is_null() || value.is_undefined() {
                continue;
            }
            let pixels = js_sys::Array::from(&value);
            let width = pixels.get(0).as_f64().unwrap_or_default() as u32;
            let height = pixels.get(1).as_f64().unwrap_or_default() as u32;
            let mut bgra = js_sys::Uint8Array::new(&pixels.get(2)).to_vec();
            for pixel in bgra.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            stream.slot.answer(
                request,
                VideoFrame {
                    width,
                    height,
                    bgra,
                },
            );
        }
    }
    fn event(&mut self, event: SdkEvent) {
        match event {
            SdkEvent::ActiveSpeakers { speakers } => {
                self.speaking = speakers
                    .into_iter()
                    .filter(|speaker| speaker.level > 0.)
                    .map(|speaker| speaker.member_id)
                    .collect();
            }
            SdkEvent::KeyImported { member_id, .. } => {
                self.refused.remove(&member_id);
                self.keyed.insert(member_id);
            }
            SdkEvent::FrameEncryptionState {
                member_id, state, ..
            } => model::note_frame_encryption(&mut self.keyed, &member_id, state),
            SdkEvent::KeyDiscarded {
                member_id, reason, ..
            } => {
                self.refused.insert(member_id, reason);
            }
            SdkEvent::Reaction {
                member_id, emoji, ..
            } => self.reactions.receive(&member_id, &emoji, Instant::now()),
            _ => {}
        }
    }
}
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_name = diddyLevels)]
    fn set_levels(levels: &str) -> Result<(), JsValue>;
}
