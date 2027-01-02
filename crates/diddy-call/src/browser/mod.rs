//! One running call in the browser: what [`crate::session`] is on the other systems.
//!
//! The page owns WebRTC, the devices and what is played (`crates/diddy-browser/web/calls.js`), and
//! supplies pictures when GPUI asks for them. The protocol and all rules are Rust's: a single task
//! owns the call and serves commands, events and roster changes.

mod canvas;
mod livekit;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use diddy_rtc::media::{PublishOptions, StreamKind};
use diddy_rtc::port::{LinkId, Wish};
use diddy_rtc::view::{CallEvent as RtcEvent, CallStatus as RtcStatus, KeyRefusal, Participant};
use matrix_sdk::sleep::sleep;
use matrix_sdk::timeout::timeout;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, oneshot};
use tracing::{debug, info, warn};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_time::{Duration, Instant};

use crate::browser_rules::{self as rules, Clips, Own};
use crate::failure::{CallFailure, CallNotice};
use crate::model::{self, Capturing, LocalFlags, SessionInputs};
use crate::reactions::{self, Reactions};
use crate::rtc;
use crate::rtc::call::{Call, JoinError};
use crate::rtc::matrix::KeyTrust;
use crate::share_quality;
use crate::share_watch::{self, ShareWatch};
use crate::video::FRAME_INTERVAL_MS;
use crate::video_demand::{VideoDemand, Wanted};
use crate::view::{
    AudioDevices, CallAudio, CallEvent, CallSessionView, ClipAudio, FrameSlot, MediaDevice,
    ShareSource, SystemSoundState, VideoFrame, VideoSource, VideoStream, VoiceSettings,
};
pub use canvas::Canvas;
use livekit::{BrowserLiveKit, OwnEvent, Page, object, words};

mod soundboard {
    use crate::pcm::{Resampler, SAMPLE_RATE, downmix};
    include!("../session/clip.rs");
}

/// What the page has made of a picture: a canvas with it, or its pixels as RGBA where the browser
/// cannot copy a canvas to the window.
fn to_frame(picture: js_sys::Object, width: u32, height: u32) -> VideoFrame {
    match picture.dyn_into::<js_sys::Uint8Array>() {
        Ok(pixels) => {
            let mut bgra = pixels.to_vec();
            for pixel in bgra.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            VideoFrame::new(width, height, bgra)
        }
        Err(canvas) => VideoFrame {
            canvas: Some(Canvas::new(canvas)),
            ..VideoFrame::new(width, height, Vec::new())
        },
    }
}

/// A clip that has started.
pub struct ClipPlaying(oneshot::Receiver<()>);

impl ClipPlaying {
    /// Waits until nothing of the clip is left: it is over, was stopped or the call has ended.
    pub async fn ended(self) {
        // Nothing is ever sent.
        let _ = self.0.await;
    }
}

include!("../session/control.rs");

const FRAME_INTERVAL: Duration = Duration::from_millis(FRAME_INTERVAL_MS);
/// As on the other systems, see `crate::ping`.
const PING_EVERY: Duration = Duration::from_secs(3);
/// How long to wait for the media servers when leaving.
const STOP_WITHIN: Duration = Duration::from_secs(5);

async fn devices(kind: &str) -> Vec<MediaDevice> {
    let devices = livekit::devices(kind).await.into_iter();
    devices.map(|(id, name)| MediaDevice { id, name }).collect()
}

/// Without permission to use one of them browsers say nothing of the others.
pub async fn list_audio_devices() -> Result<AudioDevices> {
    Ok(AudioDevices {
        inputs: devices("audioinput").await,
        outputs: devices("audiooutput").await,
    })
}

pub async fn list_camera_devices() -> Result<Vec<MediaDevice>> {
    Ok(devices("videoinput").await)
}

/// The browser shows its own picker.
pub fn list_share_sources() -> Vec<ShareSource> {
    Vec::new()
}

/// Nothing to choose from here, for the same reason.
pub fn share_choices() -> Option<Vec<ShareSource>> {
    None
}

pub fn share_preview(_source: &ShareSource) -> Option<VideoFrame> {
    None
}

/// What the page has to know of our settings. Device choices are sent separately after startup.
fn config(options: &JoinOptions, audio: &LocalFlags) -> Value {
    let voice = options.voice.processing();
    json!({
        "muted": audio.muted,
        "deafened": audio.deafened,
        "volume": crate::pcm::clamp_volume(options.volume),
        "camera": options.camera_device,
        "system": options.share_system_sound,
        "voice": {
            "echoCancellation": voice.echo_cancellation,
            "autoGainControl": voice.gain_control,
            // Browsers have only one strength.
            "noiseSuppression": options.voice.suppresses_noise(),
        },
    })
}

/// Joins the call in `room` (starting it if nobody is in it) and spawns the task that runs it.
///
/// Progress is reported on `events`, starting with a "connecting" session.
pub async fn join(
    room: matrix_sdk::Room,
    options: JoinOptions,
    events: EventSink,
) -> Result<CallHandle> {
    let room_id = room.room_id().to_string();
    let _ = events.try_send(CallEvent::Session(Some(connecting_view(
        &room_id,
        options.direct,
        options.audio,
    ))));

    let trust = if options.verified_devices_only {
        KeyTrust::VerifiedOnly
    } else {
        KeyTrust::AllDevices
    };
    let call_config = rtc::config(&room, &options)?;
    let own_device_verified = match room.client().encryption().verification_state().get() {
        matrix_sdk::encryption::VerificationState::Verified => Some(true),
        matrix_sdk::encryption::VerificationState::Unverified => Some(false),
        matrix_sdk::encryption::VerificationState::Unknown => None,
    };
    let key_notice = model::key_trust_notice(options.verified_devices_only, own_device_verified);

    let local = LocalFlags {
        muted: options.audio.muted,
        deafened: options.audio.deafened,
    };
    let (link_sender, link_events) = async_channel::unbounded();
    let (own_sender, own_events) = async_channel::unbounded();
    let mut initial = config(&options, &local);
    initial["input"] = json!(options.input_device);
    let media = BrowserLiveKit::start(&initial, link_sender, own_sender)
        .await
        .map_err(|error| {
            warn!("the page cannot start a call: {error}");
            rules::start_failure(&error)
        })?;
    // Dropped with the call or a failed join, it lets go of all devices.
    #[expect(
        clippy::arc_with_non_send_sync,
        reason = "the driver of a call is the same where there are threads"
    )]
    let media = Arc::new(media);
    let page = media.page();
    if options.video {
        // The host turns it on once the call is up.
        page.prepare_camera();
    }
    if options.output_device.is_some()
        && let Err(error) = page.output(options.output_device.clone()).await
    {
        // It may be gone since it was chosen.
        info!("playing on the default speakers: {}", words(&error));
    }
    let joined = Call::join(&room, trust, media.clone(), link_events, call_config).await;
    let call = match joined {
        Ok(call) => call,
        Err(error) => {
            page.stop().await;
            return Err(describe_join_error(error, media.cannot_encrypt()));
        }
    };
    let page = call.media.page();
    let publish_on = call.view().publish_on;
    if let Err(error) = page.publish_on(publish_on.map(|link| link.0)).await {
        warn!("publishing the microphone failed: {}", words(&error));
        page.stop().await;
        // The call leaves the room in the background.
        return Err(CallFailure::PublishMicrophone.into());
    }
    info!(room = %room_id, "joined the call");

    let encrypted = call.is_encrypted();
    let (commands, commands_rx) = async_channel::unbounded();
    let actor = Actor {
        room_id: room_id.clone(),
        encrypted,
        unverified_device: model::unverified_device_hint(
            encrypted,
            options.verified_devices_only,
            own_device_verified,
        ),
        options,
        call: Rc::new(call),
        page,
        events,
        finished: async_channel::unbounded(),
        local,
        agent: CallAudio::default(),
        key_notice,
        camera_notice: None,
        screen_notice: None,
        speaking: HashSet::new(),
        lingering: model::Lingering::default(),
        reactions: Reactions::default(),
        keyed: HashSet::new(),
        refused: HashMap::new(),
        volumes: HashMap::new(),
        levels: None,
        publish_on,
        own: Own::default(),
        clips: Clips::default(),
        shares: ShareWatch::default(),
        share_requests: HashMap::new(),
        videos: HashMap::new(),
        looked: Arc::default(),
        gone: 0,
        ping_ms: None,
        ping_at: Some(Instant::now()),
    };
    spawn_local(actor.run(commands_rx, own_events));
    Ok(CallHandle { room_id, commands })
}

fn describe_join_error(error: JoinError, cannot_encrypt: bool) -> anyhow::Error {
    warn!("joining the call failed: {error:?}");
    match error {
        _ if cannot_encrypt => rules::cannot_encrypt(),
        JoinError::Room(why) => CallFailure::RoomStateUnreadable(why),
        JoinError::Ended(reason) => model::join_failure(reason),
    }
    .into()
}

type PageResult = std::result::Result<JsValue, JsValue>;
type Reply = oneshot::Sender<Result<()>>;

/// What was asked of the page is done. It can take as long as a permission prompt is open, and the
/// call goes on meanwhile.
enum Done {
    Camera(PageResult, Reply),
    /// With the camera, and whether one was on before.
    CameraDevice(Option<String>, bool, PageResult, Reply),
    Share(PageResult, Reply),
    Input(PageResult, Reply),
    Output(Option<String>, PageResult, Reply),
    Clip,
    Ping(Option<u32>),
}

/// A video on our screen, somebody else's or our own.
struct Video {
    user_id: String,
    slot: FrameSlot,
    demand: VideoDemand,
    /// What the call server was last asked for.
    asked: Option<Wanted>,
    /// When the newest picture is from, and its size.
    newest: Vec<f64>,
    again_at: Option<Instant>,
}

struct Actor {
    room_id: String,
    options: JoinOptions,
    call: Rc<Call<BrowserLiveKit>>,
    page: Page,
    events: EventSink,
    finished: (async_channel::Sender<Done>, async_channel::Receiver<Done>),
    local: LocalFlags,
    agent: CallAudio,
    /// Whether the call's media is end-to-end encrypted.
    encrypted: bool,
    /// See [`CallSessionView::unverified_device`].
    unverified_device: bool,
    /// Why nobody can take our media key, while that holds for the call.
    key_notice: Option<CallNotice>,
    camera_notice: Option<CallNotice>,
    /// Why our screen share did not start.
    screen_notice: Option<CallNotice>,
    speaking: HashSet<String>,
    /// Remote members without a media connection, to leave out once gone.
    lingering: model::Lingering,
    /// How many of them the last view left out.
    gone: usize,
    reactions: Reactions,
    /// The members whose media key has reached us.
    keyed: HashSet<String>,
    /// Why the last media key for each member was refused, until one of theirs is taken.
    refused: HashMap<String, KeyRefusal>,
    /// Volumes set for this call only, by (member, screen share).
    volumes: HashMap<(String, bool), f32>,
    /// What the page last heard of volumes.
    levels: Option<Value>,
    /// Where our streams go.
    publish_on: Option<LinkId>,
    own: Own,
    clips: Clips,
    /// The screen shares we chose to watch.
    shares: ShareWatch,
    /// What we last asked the server about each member's share.
    share_requests: HashMap<String, bool>,
    videos: HashMap<(String, VideoSource), Video>,
    /// Somebody looks at one of them.
    looked: Arc<Notify>,
    ping_ms: Option<u32>,
    /// When to measure it again. `None` while that is under way.
    ping_at: Option<Instant>,
}

impl Actor {
    async fn run(
        mut self,
        commands: async_channel::Receiver<Command>,
        own_events: async_channel::Receiver<OwnEvent>,
    ) {
        let mut rtc_events = self.call.events();
        let mut views = self.call.views();
        let finished = self.finished.1.clone();
        let looked = self.looked.clone();
        self.roster_changed();

        let mut leaving: Option<oneshot::Sender<()>> = None;
        loop {
            let wait = self.next_wake().saturating_duration_since(Instant::now());
            tokio::select! {
                command = commands.recv() => match command {
                    Ok(Command::Leave(done)) => {
                        leaving = Some(done);
                        break;
                    }
                    Ok(command) => self.command(command),
                    Err(_) => break,
                },
                event = rtc_events.recv() => match event {
                    Ok(event) => self.rtc_event(event),
                    Err(broadcast::error::RecvError::Lagged(_)) => self.roster_changed(),
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                changed = views.changed() => {
                    let over = matches!(views.borrow_and_update().status, RtcStatus::Ended(_));
                    if changed.is_err() || over {
                        break;
                    }
                    self.roster_changed();
                }
                Ok(event) = own_events.recv() => {
                    match event {
                        OwnEvent::Changed(own) => self.own = own,
                        OwnEvent::CameraStopped => {
                            self.camera_notice = Some(CallNotice::CameraStopped);
                        }
                    }
                    self.roster_changed();
                }
                Ok(done) = finished.recv() => self.done(done),
                () = looked.notified() => {}
                () = sleep(wait) => {}
            }
            self.tick();
        }
        commands.close();
        self.finish(leaving).await;
    }

    /// When there is something to do even if nothing happens.
    fn next_wake(&self) -> Instant {
        let now = Instant::now();
        let videos = self.videos.values().filter_map(|video| {
            // The page does not say when a picture comes.
            let waits = video.slot.request_waiting().is_some();
            waits.then(|| now + FRAME_INTERVAL).or(video.again_at)
        });
        let others = [
            self.lingering.next_change(now),
            self.reactions.next_change(),
            self.ping_at,
        ];
        let first = videos.chain(others.into_iter().flatten()).min();
        first.unwrap_or(now + PING_EVERY)
    }

    fn tick(&mut self) {
        let now = Instant::now();
        self.show_videos(now);
        let gone = std::mem::replace(&mut self.gone, self.lingering.gone(now).len());
        let faded = self.reactions.next_change().is_some_and(|at| at <= now);
        if faded || gone != self.gone {
            self.reactions.expire(now);
            self.publish();
        }
        if self.ping_at.is_some_and(|at| at <= now) {
            self.ping_at = None;
            let page = self.page.clone();
            self.spawn(async move { Done::Ping(page.ping().await.as_f64().map(|ms| ms as u32)) });
        }
    }

    fn spawn(&self, work: impl Future<Output = Done> + 'static) {
        let finished = self.finished.0.clone();
        spawn_local(async move {
            // Fails once the call is over.
            let _ = finished.send(work.await).await;
        });
    }

    fn command(&mut self, command: Command) {
        let page = self.page.clone();
        match command {
            Command::AgentAudio(mask) => self.agent = mask,
            Command::SetMuted(muted) => self.local.muted = muted,
            Command::SetDeafened(deafened) => self.local.deafened = deafened,
            Command::SetVoice(voice) => self.options.voice = voice,
            Command::SetCallVolume(volume) => self.options.volume = volume,
            Command::SetVolumes(volumes) => self.options.volumes = volumes,
            Command::SetVolume {
                member,
                screen_share,
                volume,
            } => {
                self.volumes.insert((member, screen_share), volume);
            }
            Command::ShareSystemSound(on) => self.options.share_system_sound = on,
            Command::WatchShare { member, watch } => self.shares.set(&member, watch),
            Command::ScreenShare {
                source,
                smooth,
                reply,
            } => {
                // The browser asks which one.
                let _ = source;
                self.screen_notice = None;
                let options = share_options(&share_quality::share_publish_options(smooth), smooth);
                self.spawn(async move { Done::Share(page.share(object(&options)).await, reply) });
            }
            Command::StopScreenShare => {
                self.screen_notice = None;
                spawn_local(async move {
                    if let Err(error) = page.share(JsValue::UNDEFINED).await {
                        warn!("ending the screen share failed: {}", words(&error));
                    }
                });
            }
            Command::Camera { on, reply } => {
                self.camera_notice = None;
                self.spawn(async move { Done::Camera(page.camera(on).await, reply) });
            }
            Command::CameraDevice { id, reply } => {
                let was_on = self.own.camera;
                self.spawn(async move {
                    let result = page.camera_device(id.clone()).await;
                    Done::CameraDevice(id, was_on, result, reply)
                });
            }
            Command::InputDevice { id, reply } => {
                // Start in command order so a following mute can cancel the prompt immediately.
                let selection = page.input(id);
                self.spawn(async move { Done::Input(JsFuture::from(selection).await, reply) })
            }
            Command::OutputDevice { id, reply } => {
                self.spawn(async move { Done::Output(id.clone(), page.output(id).await, reply) })
            }
            Command::PlayClip {
                samples,
                local_gain,
                reply,
            } => {
                let _ = reply.send(self.play_clip(&samples, local_gain));
            }
            Command::StopClip => page.stop_clip(),
            Command::Hand { raised, reply } => {
                let call = self.call.clone();
                spawn_local(async move {
                    let result = call.wish(Wish::RaiseHand(raised)).await.map_err(|why| {
                        warn!("changing the raised hand failed: {why:?}");
                        model::hand_failure(raised, &why).into()
                    });
                    let _ = reply.send(result);
                });
            }
            Command::React { emoji, reply } => {
                let call = self.call.clone();
                spawn_local(async move {
                    let _ = reply.send(react(&call, emoji).await);
                });
            }
            Command::Leave(_) => unreachable!("the command loop handles leaving"),
        }
        self.configure();
        self.sync_streams();
        self.publish();
    }

    /// Has the page do what the switches say.
    fn configure(&self) {
        let audio = effective_audio(&self.local, self.agent);
        if audio.deafened {
            self.page.stop_clip();
        }
        self.page.configure(object(&config(&self.options, &audio)));
    }

    fn play_clip(&mut self, samples: &[f32], local_gain: f32) -> Result<ClipPlaying> {
        if model::status(&self.call.view().status) != crate::view::CallStatus::Connected {
            return Err(CallFailure::NotConnected.into());
        }
        let deafened = effective_audio(&self.local, self.agent).deafened;
        let now = Instant::now();
        if let Some(refusal) = self.clips.refusal(samples.is_empty(), deafened, now) {
            return Err(refusal.into());
        }
        let playing = self.page.play(samples, local_gain).map_err(|error| {
            warn!("the page cannot play a clip: {}", words(&error));
            CallFailure::NotConnected
        })?;
        self.clips.started();
        let (end, ended) = oneshot::channel();
        self.spawn(async move {
            let _ = JsFuture::from(playing).await;
            drop::<oneshot::Sender<()>>(end);
            Done::Clip
        });
        Ok(ClipPlaying(ended))
    }

    fn done(&mut self, done: Done) {
        let log = |what: &str, error: &JsValue| {
            let words = words(error);
            warn!("{what} failed: {words}");
            words
        };
        match done {
            Done::Camera(result, reply) => {
                let result = result.map(drop).map_err(|error| {
                    rules::camera_failure(&log("turning the camera on or off", &error)).into()
                });
                let _ = reply.send(result);
            }
            Done::CameraDevice(id, was_on, result, reply) => {
                let result = match result {
                    Ok(_) => {
                        self.options.camera_device = id;
                        Ok(())
                    }
                    Err(error) => {
                        if was_on && !self.own.camera {
                            self.camera_notice = Some(CallNotice::PreviousCameraNotRestarted);
                        }
                        Err(rules::camera_failure(&log("changing the camera", &error)).into())
                    }
                };
                let _ = reply.send(result);
            }
            Done::Share(result, reply) => {
                let failure = result.err().map(|error| log("sharing the screen", &error));
                let failure = failure.map(|error| rules::share_failure(&error));
                if failure == Some(None) {
                    self.screen_notice = Some(CallNotice::ScreenShareEnded);
                }
                let failure = failure.flatten();
                let _ = reply.send(failure.map_or(Ok(()), |failure| Err(failure.into())));
            }
            Done::Input(result, reply) => {
                let result = result.map(drop);
                let _ = reply.send(result.map_err(|error| {
                    log("changing the microphone", &error);
                    CallFailure::AudioDeviceGone.into()
                }));
            }
            Done::Output(id, result, reply) => {
                let result = result.map(|_| self.options.output_device = id);
                let _ = reply.send(result.map_err(|error| {
                    log("changing the speakers", &error);
                    CallFailure::AudioDeviceGone.into()
                }));
            }
            Done::Clip => {
                self.clips.ended(Instant::now());
                return;
            }
            Done::Ping(ping_ms) => {
                self.ping_at = Some(Instant::now() + PING_EVERY);
                if self.ping_ms == ping_ms {
                    return;
                }
                self.ping_ms = ping_ms;
            }
        }
        self.publish();
    }

    fn rtc_event(&mut self, event: RtcEvent) {
        match event {
            RtcEvent::Speaking(speakers) => {
                self.speaking = speakers
                    .into_iter()
                    .filter(|(_, level)| *level > 0.)
                    .map(|(member_id, _)| member_id)
                    .collect();
            }
            RtcEvent::KeyTaken { member_id } => {
                self.refused.remove(&member_id);
                self.keyed.insert(member_id);
            }
            RtcEvent::Decrypting { member_id, problem } => {
                model::note_frame_encryption(&mut self.keyed, &member_id, problem);
            }
            RtcEvent::KeyRefused { member_id, why } => {
                self.refused.insert(member_id, why);
            }
            RtcEvent::Reaction { member_id, emoji } => {
                self.reactions.receive(&member_id, &emoji, Instant::now());
            }
        }
        self.publish();
    }

    fn roster_changed(&mut self) {
        let view = self.call.view();
        if self.publish_on != view.publish_on {
            self.publish_on = view.publish_on;
            let (page, link) = (self.page.clone(), self.publish_on.map(|link| link.0));
            // The page tries again by itself until it is told to go elsewhere.
            spawn_local(async move {
                if let Err(error) = page.publish_on(link).await {
                    warn!("publishing again failed: {}", words(&error));
                }
            });
        }
        let connected = model::status(&view.status) == crate::view::CallStatus::Connected;
        self.lingering
            .update(&view.participants, connected, Instant::now());
        self.sync_streams();
        self.publish();
    }

    /// Everybody in the call with what they send, we first.
    fn participants(&self) -> Vec<Participant> {
        let mut all = self.call.view().participants.clone();
        if let Some(ours) = all.iter_mut().find(|it| it.is_local) {
            let muted = effective_audio(&self.local, self.agent).muted;
            ours.streams = rules::own_streams(&self.own, muted);
        }
        all
    }

    /// Makes what we receive and show match the roster and the choices. Safe to call often.
    fn sync_streams(&mut self) {
        let participants = self.participants();
        let sharing = participants
            .iter()
            .filter(|p| !p.is_local)
            .filter(|p| p.streams.iter().any(|s| s.kind == StreamKind::ScreenShare))
            .map(|p| p.member_id.clone())
            .collect();
        self.shares.update(&sharing, Instant::now());
        self.share_requests
            .retain(|member, _| participants.iter().any(|p| p.member_id == *member));
        for participant in participants.iter().filter(|p| !p.is_local) {
            let member = &participant.member_id;
            let watched = self.shares.is_watched(member);
            if self.share_requests.insert(member.clone(), watched) != Some(watched) {
                for (kind, demand) in share_watch::share_demands(watched) {
                    self.call.set_demand(member, kind, demand);
                }
            }
        }

        let watched = |member: &str| self.shares.is_watched(member);
        let mut wanted = rules::videos(&participants, watched);
        for (on, source) in [
            (self.own.camera, VideoSource::Camera),
            (self.own.screen, VideoSource::ScreenShare),
        ] {
            if on {
                wanted.insert((self.call.member_id().to_owned(), source));
            }
        }
        self.videos.retain(|key, _| wanted.contains(key));
        for (member, source) in wanted {
            let user = participants.iter().find(|p| p.member_id == member);
            let user_id = user.map(|p| p.user_id.clone()).unwrap_or_default();
            let looked = &self.looked;
            self.videos.entry((member, source)).or_insert_with(|| {
                let looked = Arc::clone(looked);
                let slot = FrameSlot::new();
                slot.on_request(move || looked.notify_one());
                Video {
                    user_id,
                    slot,
                    demand: VideoDemand::new(source),
                    asked: None,
                    newest: Vec::new(),
                    again_at: None,
                }
            });
        }

        let view = self.call.view();
        let levels = json!(rules::levels(
            &participants,
            &view.identities,
            &self.volumes,
            &self.options.volumes,
            watched,
        ));
        if self.levels.as_ref() != Some(&levels) {
            self.page.set_levels(object(&levels));
            self.levels = Some(levels);
        }
    }

    /// Gives GPUI the pictures it asked for, and tells the call server which videos to send and
    /// how large (see [`crate::video_demand`]).
    fn show_videos(&mut self, now: Instant) {
        let view = self.call.view();
        for ((member, source), video) in &mut self.videos {
            let is_ours = member == self.call.member_id();
            let identities =
                (!is_ours).then(|| view.identities.get(member).cloned().unwrap_or_default());
            let screen = *source == VideoSource::ScreenShare;
            let request = video.slot.request_waiting();
            if let Some(request) = request
                && let Some(mut newest) = self.page.look(identities.clone(), screen)
            {
                // A viewer who came anew has no picture: the same one is news to it.
                newest.push(f64::from(request.viewer));
                if newest != video.newest
                    && let [_, width, height, _] = newest[..]
                {
                    video.demand.arrived((width as u32, height as u32));
                    video.newest = newest;
                }
            }
            let step = video.demand.step(request, now);
            if let (Some(size), Some(request)) = (step.convert, request) {
                let (width, height) = rules::affordable(size);
                match self.page.frame(identities, screen, width, height) {
                    Ok(Some(picture)) => {
                        video.slot.answer(request, to_frame(picture, width, height));
                    }
                    // A still picture is not new again by itself: look anew next time.
                    Ok(None) => video.newest.clear(),
                    Err(error) => {
                        video.newest.clear();
                        debug!("no picture of {member}: {}", words(&error));
                    }
                }
            }
            video.again_at = step.again_at;
            if !is_ours && video.asked.replace(step.wanted) != Some(step.wanted) {
                let kind = if screen {
                    StreamKind::ScreenShare
                } else {
                    StreamKind::Camera
                };
                self.call.set_demand(member, kind, step.wanted.demand());
            }
        }
    }

    fn view(&self) -> CallSessionView {
        let gone = self.lingering.gone(Instant::now());
        let mut participants = self.participants();
        participants.retain(|p| !gone.contains(&p.member_id));
        let mut video: Vec<_> = self
            .videos
            .iter()
            .map(|((member_id, source), video)| VideoStream {
                member_id: member_id.clone(),
                user_id: video.user_id.clone(),
                source: *source,
                slot: video.slot.clone(),
                is_local: member_id == self.call.member_id(),
            })
            .collect();
        // Ours first.
        video.sort_by_key(|video| !video.is_local);
        let mut view = model::session_view(SessionInputs {
            room_id: &self.room_id,
            status: &self.call.view().status,
            local: &effective_audio(&self.local, self.agent),
            capturing: Capturing {
                camera: self.own.camera,
                screen: self.own.screen,
            },
            participants: &participants,
            speaking: &self.speaking,
            video,
            encrypted: self.encrypted,
            keyed: &self.keyed,
            refused: &self.refused,
            verified_only: self.options.verified_devices_only,
            talking_muted: false,
            reactions: &self.reactions,
        });
        view.mic_problem = self.own.microphone.as_deref().map(rules::mic_problem);
        view.system_sound = rules::system_sound(&self.own, self.options.share_system_sound);
        view.watching = self.shares.members();
        if self.encrypted {
            view.missing_keys = model::missing_keys(&participants, &self.keyed);
        }
        view.ping_ms = self.ping_ms;
        view.direct = self.options.direct;
        view.unverified_device = self.unverified_device;
        view.notice = self
            .camera_notice
            .or(self.screen_notice)
            .or(self.key_notice);
        view
    }

    fn publish(&self) {
        let _ = self.events.try_send(CallEvent::Session(Some(self.view())));
    }

    async fn finish(self, leaving: Option<oneshot::Sender<()>>) {
        let mut reason = crate::view::CallEndReason::Over;
        // It lets go of the devices at once, and then tells the media servers.
        let stopped = timeout(self.page.stop(), STOP_WITHIN);
        let status = self.call.view().status.clone();
        if let RtcStatus::Ended(end) = status {
            // It is leaving the room already. Nobody has to wait for that.
            reason = model::end_reason(end);
            let _ = stopped.await;
        } else {
            let _ = tokio::join!(stopped, self.call.leave());
        }
        let event = if leaving.is_none() {
            let mut view =
                connecting_view(&self.room_id, self.options.direct, CallAudio::default());
            view.status = crate::view::CallStatus::Ended(reason);
            CallEvent::Session(Some(view))
        } else {
            CallEvent::Session(None)
        };
        let _ = self.events.try_send(event);
        if let Some(done) = leaving {
            let _ = done.send(());
        }
    }
}

async fn react(call: &Call<BrowserLiveKit>, emoji: String) -> Result<()> {
    let name = reactions::reaction_name(&emoji).to_owned();
    let Err(why) = call.wish(Wish::React { emoji, name }).await else {
        return Ok(());
    };
    warn!("sending a reaction failed: {why:?}");
    reactions::reaction_failure(&why).map_or(Ok(()), |failure| Err(failure.into()))
}

/// For the page, see `BrowserCall.share`.
fn share_options(options: &PublishOptions, smooth: bool) -> Value {
    let (width, height) = options.size;
    json!({
        "width": width,
        "height": height,
        "fps": options.max_framerate,
        "bitrate": options.max_bitrate_bps,
        "smooth": smooth,
    })
}
