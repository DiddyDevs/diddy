//! One running call: joins it ([`crate::rtc`]), runs the audio and
//! camera and screen pipelines and keeps the UI's view of the call up to date.
//!
//! The session is an actor. [`join`] does the slow part (membership,
//! key exchange, media server, devices) and returns a [`CallHandle`];
//! afterwards a single task owns everything and serves commands, events
//! and roster changes, so no state needs locking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use diddy_rtc::media::{AudioFrame, PublishOptions, StreamKind, VideoFrame};
use diddy_rtc::port::Wish;
use diddy_rtc::view::{CallEvent as RtcEvent, CallStatus as RtcStatus, KeyRefusal};
use futures_util::StreamExt as _;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::audio::{self, Capture, Playback, PlaybackMix, Processing};
use crate::camera::{self, CameraInput};
use crate::early_camera::EarlyCamera;
use crate::failure::{CallFailure, CallNotice};
use crate::microphone::diagnosis::{self, MicAccess, OpenFailure, Watchdog};
use crate::microphone::muted_talk::Reminder;
use crate::microphone::{self, MicCommand};
use crate::model::{self, Capturing, LocalFlags, SessionInputs};
use crate::pcm;
use crate::ping;
use crate::reactions::{self, Reactions};
use crate::rtc;
use crate::rtc::call::JoinError;
use crate::rtc::livekit::LocalTrack;
use crate::rtc::matrix::KeyTrust;
use crate::rtc::native::Call;
use crate::screen::{self, ScreenCapture};
use crate::share_quality;
use crate::share_watch::{self, ShareWatch};
use crate::soundboard::{self, ClipPlaying};
use crate::view::{
    CallAudio, CallEvent, CallSessionView, ClipAudio, MicProblem, ShareSource, SystemSoundState,
    VideoSource, VideoStream, VoiceSettings,
};

#[cfg(test)]
mod camera_tests;
mod camera_track;
mod remote_video;
mod system_sound;
use camera_track::CameraTrack;
pub(crate) use remote_video::receive_video;
use remote_video::{RemoteVideo, convert};
use system_sound::SystemSound;

include!("session/control.rs");

/// How often the microphone and the speakers are checked on: whether they
/// still work, and whether the system still lets us use the microphone.
const DEVICE_CHECK_EVERY: Duration = Duration::from_secs(1);
pub use audio::list_devices as list_audio_devices;
pub use camera::list_devices as list_camera_devices;
pub use screen::list_sources as list_share_sources;
pub use screen::{share_choices, share_preview};

async fn start_capture(
    track: Arc<dyn LocalTrack>,
    source: Option<ShareSource>,
    interval: Duration,
) -> Result<ScreenCapture> {
    #[cfg(target_os = "ios")]
    {
        let _ = (source, interval);
        ScreenCapture::of_this_phone(track)
    }
    #[cfg(not(target_os = "ios"))]
    {
        // Lets a test play the extension of a phone, see crates/diddy/TEST_CONTROL.md.
        #[cfg(feature = "test-control")]
        if std::env::var_os("DIDDY_TEST_PHONE_SCREEN").is_some() {
            return ScreenCapture::of_this_phone(track);
        }
        ScreenCapture::start(track, source, interval).await
    }
}

/// Opens the microphone and the speakers; blocks until the system has answered.
fn open_devices(
    input: Option<&str>,
    output: Option<&str>,
    processing: &Processing,
    frames: async_channel::Sender<AudioFrame>,
) -> (Result<Capture>, Result<Playback>) {
    (
        Capture::start(input, processing.clone(), frames, true),
        Playback::start(output, processing.clone(), true),
    )
}

/// Joins the call in `room` (starting it if nobody is in it) and spawns the
/// task that runs it on the current Tokio runtime.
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
    let config = rtc::config(&room, &options)?;
    let own_device_verified = match room.client().encryption().verification_state().get() {
        matrix_sdk::encryption::VerificationState::Verified => Some(true),
        matrix_sdk::encryption::VerificationState::Unverified => Some(false),
        matrix_sdk::encryption::VerificationState::Unknown => None,
    };
    let key_notice = model::key_trust_notice(options.verified_devices_only, own_device_verified);
    if let Some(notice) = key_notice {
        warn!("{notice}");
    }
    let processing = Processing::new(options.voice);
    let (frames_tx, frames_rx) = async_channel::bounded(50);
    // Opening them can take a second, which the connection needs as well. Whatever the call
    // comes to, they are closed again when nobody takes them.
    #[cfg(target_os = "ios")]
    let route_revision = diddy_audio::devices::route_revision();
    let devices = tokio::task::spawn_blocking({
        let (input, output) = (options.input_device.clone(), options.output_device.clone());
        let (processing, frames) = (processing.clone(), frames_tx.clone());
        move || open_devices(input.as_deref(), output.as_deref(), &processing, frames)
    });
    // The camera as well. The host turns it on once the call is up.
    let early_camera = if options.video {
        let id = options.camera_device.clone();
        EarlyCamera::of(id.clone(), camera_track::Opening::start(id))
    } else {
        EarlyCamera::default()
    };
    let call = Call::join(&room, trust, config)
        .await
        .map_err(describe_join_error)?;
    info!(room = %room_id, "joined the call");

    let local_member = call.member_id().to_owned();
    // Off in a room that is not encrypted.
    let encrypted = call.is_encrypted();
    let mut notice = None;
    #[cfg(feature = "test-control")]
    tokio::spawn(crate::meter::log_while_in_call(crate::meter::begin_call()));

    let microphone = call.publish(PublishOptions::audio(StreamKind::Microphone));
    let (mic, devices) = tokio::join!(microphone, devices);
    let mic = mic.context(CallFailure::PublishMicrophone)?;
    let (capture, playback) = devices.context("opening the audio devices was interrupted")?;
    if options.audio.muted {
        mic.set_muted(true);
    }
    let mut mic_failure = None;
    let capture = match capture {
        Ok(capture) => Some(capture),
        Err(err) => {
            warn!("microphone unavailable: {err:#}");
            mic_failure = Some(audio::why_it_failed(&err));
            None
        }
    };
    let playback = match playback {
        Ok(playback) => Some(playback),
        Err(err) => {
            warn!("speakers unavailable: {err:#}");
            notice = Some(CallNotice::NoSpeakers);
            None
        }
    };
    // What was said before the others could hear us.
    while frames_rx.try_recv().is_ok() {}
    let (heard_muted, muted_talk) = async_channel::unbounded();
    let (mic_commands, mic_pump) = microphone::spawn(
        mic,
        frames_rx,
        playback.as_ref().map(Playback::mix),
        options.audio,
        processing.clone(),
        heard_muted,
    );

    if let Some(playback) = &playback {
        playback.set_volume(options.volume);
        playback.set_deafened(options.audio.deafened);
    }

    let (commands_tx, commands_rx) = async_channel::unbounded();
    let actor = Actor {
        room_id: room_id.clone(),
        direct: options.direct,
        call: Some(call),
        events,
        local_member,
        agent: CallAudio::default(),
        local: LocalFlags {
            muted: options.audio.muted,
            deafened: options.audio.deafened,
        },
        notice,
        key_notice,
        speaking: HashSet::new(),
        lingering: model::Lingering::default(),
        muted_talk,
        reminder: Reminder::default(),
        reactions: Reactions::default(),
        encrypted,
        keyed: HashSet::new(),
        refused: HashMap::new(),
        verified_only: options.verified_devices_only,
        unverified_device: model::unverified_device_hint(
            encrypted,
            options.verified_devices_only,
            own_device_verified,
        ),
        ping_ms: None,
        ping: None,
        processing,
        #[cfg(target_os = "ios")]
        route_revision,
        input_device: options.input_device,
        output_device: options.output_device,
        frames_tx,
        mic_commands,
        mic_pump,
        capture,
        mic_failure,
        mic_access: microphone::access::current(),
        mic_watchdog: Watchdog::new(Instant::now()),
        playback,
        speaker_watchdog: Watchdog::new(Instant::now()),
        volume: options.volume,
        volumes: HashMap::new(),
        people_volumes: options.volumes,
        shares: ShareWatch::default(),
        share_requests: HashMap::new(),
        remote: HashMap::new(),
        video: HashMap::new(),
        video_changed: Arc::default(),
        screen: None,
        share_system_sound: options.share_system_sound,
        system_sound: None,
        system_sound_error: None,
        camera_device: options.camera_device,
        early_camera,
        camera: None,
        camera_start: None,
        camera_notice: None,
        screen_notice: None,
    };
    tokio::spawn(actor.run(commands_rx));
    Ok(CallHandle {
        room_id,
        commands: commands_tx,
    })
}

fn describe_join_error(error: JoinError) -> anyhow::Error {
    warn!("joining the call failed: {error:?}");
    match error {
        JoinError::Room(why) => CallFailure::RoomStateUnreadable(why),
        JoinError::Ended(reason) => model::join_failure(reason),
    }
    .into()
}

/// Takes one of our own streams down, which the call controls read from the roster.
async fn retract(call: Option<&Call>, kind: StreamKind) {
    if let Some(call) = call {
        call.unpublish(kind).await;
    }
}

/// Neither producer may keep sending while the server takes down a track.
async fn stop_share<C, F: Future<Output = ()>>(
    screen: Option<C>,
    sound: Option<SystemSound>,
    unpublish: impl Fn(StreamKind) -> F,
) {
    let had_screen = screen.is_some();
    let had_sound = sound.is_some();
    drop(screen);
    if let Some(sound) = sound {
        sound.stop_capture().await;
    }
    if had_screen {
        unpublish(StreamKind::ScreenShare).await;
    }
    if had_sound {
        unpublish(StreamKind::ScreenShareAudio).await;
    }
}

#[tokio::test(start_paused = true)]
async fn delayed_video_retraction_cannot_keep_system_sound_alive() {
    let (video, screen) = oneshot::channel::<()>();
    let (audio, capture) = oneshot::channel::<()>();
    let sound = SystemSound {
        task: tokio::spawn(async move {
            let _capture = capture;
            std::future::pending().await
        }),
    };
    let retracted = std::cell::RefCell::new(Vec::new());
    let unpublish = |kind| {
        assert!(video.is_closed());
        assert!(audio.is_closed());
        let retracted = &retracted;
        async move {
            if kind == StreamKind::ScreenShare {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            retracted.borrow_mut().push(kind);
        }
    };
    stop_share(Some(screen), Some(sound), unpublish).await;
    assert_eq!(
        retracted.into_inner(),
        [StreamKind::ScreenShare, StreamKind::ScreenShareAudio]
    );
}

#[tokio::test]
async fn stopping_a_silent_share_only_retracts_video() {
    let (video, screen) = oneshot::channel::<()>();
    let retracted = std::cell::Cell::new(None);
    stop_share(Some(screen), None, |kind| {
        assert!(video.is_closed());
        assert_eq!(retracted.replace(Some(kind)), None);
        std::future::ready(())
    })
    .await;
    assert_eq!(retracted.get(), Some(StreamKind::ScreenShare));
}

#[test]
fn dictation_masks_audio_without_overwriting_user_choices() {
    let mut requested = LocalFlags::default();
    let mask = CallAudio {
        muted: true,
        deafened: true,
    };
    assert!(effective_audio(&requested, mask).muted);
    requested.muted = true;
    let restored = effective_audio(&requested, CallAudio::default());
    assert!(restored.muted && !restored.deafened);
}

type Reply = oneshot::Sender<Result<()>>;

struct CameraStart {
    starting: camera_track::Starting,
    purpose: Purpose,
    /// Who waits to hear whether the camera came on.
    replies: Vec<Reply>,
}

impl CameraStart {
    fn new(
        early: Option<camera_track::Opening>,
        device: Option<String>,
        purpose: Purpose,
        replies: Vec<Reply>,
    ) -> Self {
        Self {
            starting: camera_track::Starting::new(early, device),
            purpose,
            replies,
        }
    }
}

enum Purpose {
    On,
    /// Another camera takes the place of one that was on. `from` is the one to go back to.
    Switch {
        from: Option<String>,
    },
    /// The way back after a switch that failed.
    Restore,
}

/// `error` for one more who waits for the same.
fn again(error: &anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<CallFailure>() {
        Some(failure) => failure.clone().into(),
        None => anyhow::anyhow!("{error:#}"),
    }
}

fn answer(replies: Vec<Reply>, result: Result<()>) {
    let mut replies = replies.into_iter();
    let Some(first) = replies.next() else {
        return;
    };
    for reply in replies {
        let _ = reply.send(result.as_ref().map(|()| ()).map_err(again));
    }
    let _ = first.send(result);
}

struct Actor {
    room_id: String,
    /// See [`CallSessionView::direct`].
    direct: bool,
    call: Option<Call>,
    events: EventSink,
    local_member: String,
    agent: CallAudio,
    local: LocalFlags,
    notice: Option<CallNotice>,
    /// Why nobody can take our media key, while that holds for the call.
    key_notice: Option<CallNotice>,
    speaking: HashSet<String>,
    /// Remote members without a media connection, to leave out once gone.
    lingering: model::Lingering,
    /// Speech into the muted microphone, with the number of the switches it was heard under.
    muted_talk: async_channel::Receiver<u64>,
    /// The reminder that answers it.
    reminder: Reminder,
    /// The emoji on the tiles.
    reactions: Reactions,
    /// Whether the call's media is end-to-end encrypted.
    encrypted: bool,
    /// The members whose media key has reached us.
    keyed: HashSet<String>,
    /// Why the last media key for each member was refused, until one of
    /// theirs is taken.
    refused: HashMap<String, KeyRefusal>,
    /// Media keys are only exchanged with verified devices.
    verified_only: bool,
    /// See [`CallSessionView::unverified_device`].
    unverified_device: bool,
    /// The last measured round trip to the call server.
    ping_ms: Option<u32>,
    /// A measurement under way.
    ping: Option<JoinHandle<Option<u32>>>,
    processing: Processing,
    #[cfg(target_os = "ios")]
    route_revision: usize,
    input_device: Option<String>,
    output_device: Option<String>,
    frames_tx: async_channel::Sender<AudioFrame>,
    mic_commands: async_channel::Sender<MicCommand>,
    mic_pump: JoinHandle<()>,
    capture: Option<Capture>,
    /// Why the microphone could not be opened, while it could not.
    mic_failure: Option<OpenFailure>,
    /// What the system last said about our use of it.
    mic_access: MicAccess,
    mic_watchdog: Watchdog,
    playback: Option<Playback>,
    speaker_watchdog: Watchdog,
    /// Volumes set for us only, by (member, screen share); reapplied when the
    /// speakers change.
    volumes: HashMap<(String, bool), f32>,
    /// The same by (user, screen share), for all their devices.
    people_volumes: HashMap<(String, bool), f32>,
    volume: f32,
    /// The screen shares we chose to watch.
    shares: ShareWatch,
    /// What we last asked the server about each member's share.
    share_requests: HashMap<String, bool>,
    /// Receiving tasks by (member, stream).
    remote: HashMap<(String, StreamKind), JoinHandle<()>>,
    video: HashMap<(String, VideoSource), RemoteVideo>,
    /// What we want of one of them changed.
    video_changed: Arc<Notify>,
    screen: Option<ScreenCapture>,
    /// The switch "Share system sound".
    share_system_sound: bool,
    system_sound: Option<SystemSound>,
    /// Why the current share has no sound although the switch is on.
    system_sound_error: Option<(String, Option<CallFailure>)>,
    camera_device: Option<String>,
    /// Opened with the join and not turned on yet.
    early_camera: EarlyCamera<camera_track::Opening>,
    camera: Option<CameraTrack>,
    /// The camera that is on its way.
    camera_start: Option<CameraStart>,
    camera_notice: Option<CallNotice>,
    /// Why our screen share ended by itself.
    screen_notice: Option<CallNotice>,
}

impl Actor {
    async fn run(mut self, commands: async_channel::Receiver<Command>) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let mut rtc_events = call.events();
        let mut views = call.views();
        self.sync_streams();
        self.note_lingering();
        self.publish();

        let mut device_check = tokio::time::interval(DEVICE_CHECK_EVERY);
        device_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ping_due = tokio::time::interval(ping::EVERY);
        ping_due.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let video_changed = self.video_changed.clone();
        let muted_talk = self.muted_talk.clone();

        let mut leaving: Option<oneshot::Sender<()>> = None;
        loop {
            let gone_at = self.lingering.next_change(Instant::now());
            let reminder_over_at = self.reminder.until();
            let reaction_over_at = self.reactions.next_change();
            tokio::select! {
                command = commands.recv() => match command {
                    Ok(Command::Leave(done)) => {
                        leaving = Some(done);
                        break;
                    }
                    Ok(command) => self.command(command).await,
                    Err(_) => break,
                },
                event = rtc_events.recv() => match event {
                    Ok(event) => self.rtc_event(event),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        self.sync_streams();
                        self.publish();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                changed = views.changed() => {
                    let over = matches!(views.borrow_and_update().status, RtcStatus::Ended(_));
                    if changed.is_err() || over {
                        break;
                    }
                    self.sync_streams();
                    self.note_lingering();
                    self.publish();
                }
                () = video_changed.notified() => self.ask_for_video(),
                _ = device_check.tick() => {
                    #[cfg(target_os = "ios")]
                    {
                        let current = diddy_audio::devices::route_revision();
                        if current != self.route_revision {
                            // One change may replace both RemoteIO formats.
                            self.route_revision = current;
                            let now = Instant::now();
                            self.mic_watchdog = Watchdog::new(now);
                            self.speaker_watchdog = Watchdog::new(now);
                            self.reopen_microphone();
                            self.reopen_speakers();
                        }
                    }
                    self.check_microphone();
                    self.check_speakers();
                }
                _ = ping_due.tick(), if self.ping.is_none() => self.measure_ping(),
                measured = async {
                    match self.ping.as_mut() {
                        Some(task) => task.await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.ping = None;
                    let ping_ms = measured.ok().flatten();
                    if self.ping_ms != ping_ms {
                        self.ping_ms = ping_ms;
                        self.publish();
                    }
                }
                () = async move {
                    match gone_at {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending().await,
                    }
                } => self.publish(),
                Ok(heard) = muted_talk.recv() => self.remind(heard),
                () = async move {
                    match reminder_over_at {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.reminder.expire();
                    self.publish();
                }
                () = async move {
                    match reaction_over_at {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.reactions.expire(Instant::now());
                    self.publish();
                }
                result = async {
                    match self.system_sound.as_mut() {
                        Some(sound) => (&mut sound.task).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let (reason, failure) =
                        result.unwrap_or_else(|err| (err.to_string(), None));
                    warn!("sharing the system sound stopped: {reason}");
                    if let Some(sound) = self.system_sound.take() {
                        sound.finish(self.call.as_ref()).await;
                    }
                    self.system_sound_error = Some((reason, failure));
                    self.publish();
                }
                result = async {
                    match self.camera.as_mut() {
                        Some(camera) => (&mut camera.task).await,
                        None => std::future::pending().await,
                    }
                } => {
                    match result {
                        Ok(Err(err)) => warn!("camera capture stopped: {err:#}"),
                        Err(err) => warn!("camera task stopped: {err}"),
                        Ok(Ok(())) => {}
                    }
                    if let Some(camera) = self.camera.take() {
                        camera.finish(self.call.as_ref()).await;
                    }
                    self.camera_notice = Some(CallNotice::CameraStopped);
                    self.publish();
                }
                started = async {
                    match self.camera_start.as_mut() {
                        Some(start) => start.starting.ready().await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.camera_started(started).await;
                    self.publish();
                }
                () = async {
                    match self.screen.as_mut() {
                        Some(screen) => screen.failed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    self.stop_screen_share().await;
                    self.screen_notice = Some(CallNotice::ScreenShareEnded);
                    self.publish();
                }
            }
        }
        self.finish(leaving).await;
    }

    fn mic_problem(&self) -> Option<MicProblem> {
        diagnosis::problem(
            self.mic_access,
            self.mic_failure.as_ref(),
            self.mic_watchdog.is_stuck(),
            self.processing.failing(),
        )
    }

    /// Opens a microphone that has gone quiet again, and notices when the
    /// system takes it away or gives it back.
    fn check_microphone(&mut self) {
        let before = self.mic_problem();
        let now = Instant::now();
        let access = microphone::access::current();
        let allowed_again = self.mic_access != MicAccess::Open && access == MicAccess::Open;
        self.mic_access = access;
        if self.capture.as_ref().is_some_and(Capture::take_delivered) {
            self.mic_watchdog.heard(now);
        }
        // A stream opened while we were not allowed may stay silent for good.
        if self.mic_watchdog.reopen_due(now) || allowed_again {
            self.reopen_microphone();
        }
        if self.mic_problem() != before {
            self.publish();
        }
    }

    fn reopen_microphone(&mut self) {
        info!("opening the microphone again");
        // Release the old stream first: some systems allow only one.
        self.capture = None;
        match Capture::start(
            self.input_device.as_deref(),
            self.processing.clone(),
            self.frames_tx.clone(),
            true,
        ) {
            Ok(capture) => {
                self.capture = Some(capture);
                self.mic_failure = None;
            }
            Err(err) => {
                debug!("the microphone still does not open: {err:#}");
                self.mic_failure = Some(audio::why_it_failed(&err));
            }
        }
    }

    /// The speakers may be unplugged, or there were none when the call
    /// started.
    fn check_speakers(&mut self) {
        let now = Instant::now();
        if self.playback.as_ref().is_some_and(Playback::take_asked) {
            self.speaker_watchdog.heard(now);
        }
        if !self.speaker_watchdog.reopen_due(now) {
            return;
        }
        self.reopen_speakers();
    }

    fn reopen_speakers(&mut self) {
        info!("opening the speakers again");
        self.playback = None;
        match Playback::start(self.output_device.as_deref(), self.processing.clone(), true) {
            Ok(playback) => {
                self.playback = Some(playback);
                if self.notice == Some(CallNotice::NoSpeakers) {
                    self.notice = None;
                }
            }
            Err(err) => {
                debug!("the speakers do not open: {err:#}");
                self.notice.get_or_insert(CallNotice::NoSpeakers);
            }
        }
        self.move_to_playback();
        self.publish();
    }

    /// Asks the connection for the round trip to the call server, without
    /// making the call wait for the answer.
    fn measure_ping(&mut self) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        self.ping = Some(tokio::spawn(call.round_trip()));
    }

    /// Notes who has lost their media connection (#38).
    fn note_lingering(&mut self) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let connected = model::status(&call.status()) == crate::view::CallStatus::Connected;
        let participants = call.participants();
        self.lingering
            .update(&participants, connected, Instant::now());
    }

    /// Somebody talks into the muted microphone. Says so if there is anybody to miss it.
    fn remind(&mut self, heard: u64) {
        let usable = self.processing.cancels_echo()
            && self.call.as_ref().is_some_and(|call| {
                let gone = self.lingering.gone(Instant::now());
                model::status(&call.status()) == crate::view::CallStatus::Connected
                    && call
                        .participants()
                        .iter()
                        .any(|p| !p.is_local && !gone.contains(&p.member_id))
            });
        let now = Instant::now();
        if self
            .reminder
            .heard(heard, &self.local, self.agent, usable, now)
        {
            let _ = self.mic_commands.try_send(MicCommand::Reminded);
            self.publish();
        }
    }

    /// Passes on to the microphone whether it is muted, after any of the switches: what it
    /// heard before one of them no longer counts.
    fn mute_microphone(&mut self) {
        let muted = self.local.muted || self.agent.muted;
        let switches = self.reminder.switched(&self.local, self.agent);
        let _ = self
            .mic_commands
            .try_send(MicCommand::Mute(muted, switches));
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::AgentAudio(mask) => {
                self.agent = mask;
                self.mute_microphone();
                let flags = effective_audio(&self.local, mask);
                let _ = self
                    .mic_commands
                    .try_send(MicCommand::Deafen(flags.deafened));
                if let Some(playback) = &self.playback {
                    playback.set_deafened(flags.deafened);
                }
                self.publish();
            }
            Command::SetMuted(muted) => {
                self.local.muted = muted;
                self.mute_microphone();
                self.publish();
            }
            Command::SetVoice(voice) => self.processing.configure(voice),
            Command::SetCallVolume(volume) => {
                self.volume = volume;
                if let Some(playback) = &self.playback {
                    playback.set_volume(volume);
                }
            }
            Command::SetDeafened(deafened) => {
                self.local.deafened = deafened;
                self.mute_microphone();
                let _ = self
                    .mic_commands
                    .try_send(MicCommand::Deafen(deafened || self.agent.deafened));
                if let Some(playback) = &self.playback {
                    playback.set_deafened(deafened || self.agent.deafened);
                }
                self.publish();
            }
            Command::SetVolumes(volumes) => {
                self.people_volumes = volumes;
                self.apply_volumes();
            }
            Command::SetVolume {
                member,
                screen_share,
                volume,
            } => {
                let volume = crate::pcm::clamp_volume(volume);
                self.volumes.insert((member, screen_share), volume);
                self.apply_volumes();
            }
            Command::ScreenShare {
                source,
                smooth,
                reply,
            } => {
                let result = self.start_screen_share(source, smooth).await;
                let _ = reply.send(result);
                self.publish();
            }
            Command::StopScreenShare => {
                self.stop_screen_share().await;
                self.publish();
            }
            Command::ShareSystemSound(on) => {
                self.share_system_sound = on;
                self.sync_system_sound().await;
                self.publish();
            }
            Command::WatchShare { member, watch } => {
                self.shares.set(&member, watch);
                self.sync_streams();
                self.publish();
            }
            Command::InputDevice { id, reply } => {
                let result = self.switch_input(id);
                let _ = reply.send(result);
                self.publish();
            }
            Command::OutputDevice { id, reply } => {
                let result = self.switch_output(id);
                let _ = reply.send(result);
                self.publish();
            }
            Command::Camera { on, reply } => {
                self.set_camera(on, reply).await;
                self.publish();
            }
            Command::CameraDevice { id, reply } => {
                self.switch_camera(id, reply).await;
                self.publish();
            }
            Command::PlayClip {
                samples,
                local_gain,
                reply,
            } => {
                let connected = self.call.as_ref().is_some_and(|call| {
                    model::status(&call.status()) == crate::view::CallStatus::Connected
                });
                if !connected {
                    let _ = reply.send(Err(CallFailure::NotConnected.into()));
                } else {
                    // The microphone task answers.
                    let _ = self.mic_commands.try_send(MicCommand::Play {
                        samples,
                        local_gain,
                        reply,
                    });
                }
            }
            Command::StopClip => {
                let _ = self.mic_commands.try_send(MicCommand::StopClip);
            }
            Command::Hand { raised, reply } => {
                let _ = reply.send(self.set_hand(raised).await);
            }
            Command::React { emoji, reply } => {
                let _ = reply.send(self.react(&emoji).await);
            }
            // Handled by the loop.
            Command::Leave(done) => {
                let _ = done.send(());
            }
        }
    }

    async fn set_hand(&self, raised: bool) -> Result<()> {
        let call = self.call.as_ref().context(CallFailure::CallEnded)?;
        call.wish(Wish::RaiseHand(raised)).await.map_err(|why| {
            warn!("changing the raised hand failed: {why:?}");
            model::hand_failure(raised, &why).into()
        })
    }

    async fn react(&self, emoji: &str) -> Result<()> {
        let call = self.call.as_ref().context(CallFailure::CallEnded)?;
        let wish = Wish::React {
            emoji: emoji.to_owned(),
            name: reactions::reaction_name(emoji).to_owned(),
        };
        let Err(why) = call.wish(wish).await else {
            return Ok(());
        };
        warn!("sending a reaction failed: {why:?}");
        reactions::reaction_failure(&why).map_or(Ok(()), |failure| Err(failure.into()))
    }

    fn switch_input(&mut self, id: Option<String>) -> Result<()> {
        // Release the old device first: some systems allow one capture stream.
        self.capture = None;
        let open = |id: Option<&str>, fallback| {
            Capture::start(
                id,
                self.processing.clone(),
                self.frames_tx.clone(),
                fallback,
            )
        };
        let capture = open(id.as_deref(), false);
        match capture {
            Ok(capture) => {
                self.capture = Some(capture);
                self.input_device = id;
                self.mic_failure = None;
                self.mic_watchdog = Watchdog::new(Instant::now());
                Ok(())
            }
            Err(err) => {
                match open(self.input_device.as_deref(), true) {
                    Ok(capture) => {
                        self.capture = Some(capture);
                        self.mic_failure = None;
                    }
                    Err(old) => self.mic_failure = Some(audio::why_it_failed(&old)),
                }
                Err(err)
            }
        }
    }

    fn apply_volumes(&self) {
        for (member, kind) in self.remote.keys() {
            self.apply_volume(member, *kind);
        }
    }

    /// Before the first sound of a stream too, so that nobody who is muted or
    /// quiet is loud for a moment.
    fn apply_volume(&self, member: &str, kind: StreamKind) {
        let screen_share = match kind {
            StreamKind::Microphone => false,
            StreamKind::ScreenShareAudio => true,
            _ => return,
        };
        let (Some(playback), Some(call)) = (&self.playback, &self.call) else {
            return;
        };
        let user = || {
            let mut participants = call.participants().into_iter();
            let user_id = participants.find(|p| p.member_id == member)?.user_id;
            self.people_volumes.get(&(user_id, screen_share)).copied()
        };
        let volume = self.volumes.get(&(member.to_owned(), screen_share));
        let volume = volume.copied().or_else(user).unwrap_or(1.);
        if screen_share {
            playback.set_gain(&pcm::screen_share_queue(member), volume);
        } else {
            playback.set_gain(member, volume);
        }
    }

    fn switch_output(&mut self, id: Option<String>) -> Result<()> {
        self.playback = None;
        let open =
            |id: Option<&str>, fallback| Playback::start(id, self.processing.clone(), fallback);
        let result = match open(id.as_deref(), false) {
            Ok(playback) => {
                self.playback = Some(playback);
                self.output_device = id;
                if self.notice == Some(CallNotice::NoSpeakers) {
                    self.notice = None;
                }
                Ok(())
            }
            Err(err) => {
                self.playback = open(self.output_device.as_deref(), true).ok();
                Err(err)
            }
        };
        self.speaker_watchdog = Watchdog::new(Instant::now());
        self.move_to_playback();
        result
    }

    /// Plays everything on the speakers that are open now.
    fn move_to_playback(&mut self) {
        if let Some(playback) = &self.playback {
            playback.set_deafened(self.local.deafened || self.agent.deafened);
            playback.set_volume(self.volume);
        }
        self.apply_volumes();
        // Soundboard clips follow the call to whichever device is open now.
        let _ = self.mic_commands.try_send(MicCommand::Playback(
            self.playback.as_ref().map(Playback::mix),
        ));
        // Running receive tasks hold the old mix; restart them on the new one.
        let sounds: Vec<_> = self
            .remote
            .keys()
            .filter(|(_, kind)| {
                matches!(kind, StreamKind::Microphone | StreamKind::ScreenShareAudio)
            })
            .cloned()
            .collect();
        for (member, kind) in sounds {
            self.stop_receiving(&member, kind);
        }
        self.sync_streams();
    }

    /// Does not wait for a camera to start: [`Self::camera_started`] answers then.
    async fn set_camera(&mut self, on: bool, reply: Reply) {
        self.camera_notice = None;
        if on {
            if self.camera.is_some() {
                let _ = reply.send(Ok(()));
            } else if let Some(start) = &mut self.camera_start {
                start.replies.push(reply);
            } else {
                let early = self.early_camera.take();
                let device = self.camera_device.clone();
                self.camera_start = Some(CameraStart::new(early, device, Purpose::On, vec![reply]));
            }
            return;
        }
        if let Some(early) = self.early_camera.take() {
            early.close().await;
        }
        if let Some(start) = self.camera_start.take() {
            start.starting.cancel().await;
            // Called off, which is no failure.
            answer(start.replies, Ok(()));
        }
        if let Some(camera) = self.camera.take() {
            camera.stop(self.call.as_ref()).await;
        }
        let _ = reply.send(Ok(()));
    }

    async fn switch_camera(&mut self, id: Option<String>, reply: Reply) {
        if self.camera_device == id {
            match &mut self.camera_start {
                Some(start) => start.replies.push(reply),
                None => {
                    let _ = reply.send(Ok(()));
                }
            }
            return;
        }
        if let Some(stale) = self.early_camera.choose(&id) {
            stale.close().await;
        }
        let (from, mut replies) = match self.camera_start.take() {
            Some(start) => {
                start.starting.cancel().await;
                let from = match start.purpose {
                    // The last one that worked.
                    Purpose::Switch { from } => from,
                    Purpose::On | Purpose::Restore => self.camera_device.clone(),
                };
                (from, start.replies)
            }
            None if self.camera.is_some() => (self.camera_device.clone(), Vec::new()),
            None => {
                self.camera_device = id;
                let _ = reply.send(Ok(()));
                return;
            }
        };
        replies.push(reply);
        self.camera_notice = None;
        if let Some(camera) = self.camera.take() {
            camera.stop(self.call.as_ref()).await;
        }
        self.camera_device.clone_from(&id);
        self.camera_start = Some(CameraStart::new(
            None,
            id,
            Purpose::Switch { from },
            replies,
        ));
    }

    /// The camera that was on its way has its first picture, or will not have one.
    async fn camera_started(&mut self, started: Result<(CameraInput, VideoFrame)>) {
        let Some(start) = self.camera_start.take() else {
            return;
        };
        let published = match started {
            Ok((input, first)) => CameraTrack::start(self.call.as_ref(), input, first).await,
            Err(error) => Err(error),
        };
        let result = match published {
            Ok(camera) => {
                self.camera = Some(camera);
                Ok(())
            }
            Err(error) => {
                warn!("the camera did not start: {error:#}");
                match start.purpose {
                    Purpose::On => {}
                    Purpose::Switch { from } => {
                        self.camera_device.clone_from(&from);
                        self.camera_start =
                            Some(CameraStart::new(None, from, Purpose::Restore, Vec::new()));
                    }
                    Purpose::Restore => {
                        self.camera_notice = Some(CallNotice::PreviousCameraNotRestarted);
                    }
                }
                Err(error)
            }
        };
        answer(start.replies, result);
    }

    async fn start_screen_share(
        &mut self,
        source: Option<ShareSource>,
        smooth: bool,
    ) -> Result<()> {
        // The recording of a phone has a pace of its own.
        let smooth = smooth && !cfg!(target_os = "ios");
        if self.screen.is_some() {
            return Ok(());
        }
        self.screen_notice = None;
        let Some(call) = self.call.as_ref() else {
            bail!(CallFailure::CallEnded);
        };
        let track = call
            .publish(share_quality::share_publish_options(smooth))
            .await
            .context(CallFailure::PublishScreenShare)?;
        match start_capture(track.clone(), source, share_quality::share_interval(smooth)).await {
            Ok(capture) => {
                self.screen = Some(capture);
                self.sync_system_sound().await;
                Ok(())
            }
            Err(err) => {
                retract(Some(call), StreamKind::ScreenShare).await;
                Err(err)
            }
        }
    }

    async fn stop_screen_share(&mut self) {
        self.system_sound_error = None;
        let call = self.call.as_ref();
        stop_share(self.screen.take(), self.system_sound.take(), move |kind| {
            retract(call, kind)
        })
        .await;
    }

    /// Publishes or retracts the system sound to match the switch and the
    /// share. A failure leaves the share without sound.
    async fn sync_system_sound(&mut self) {
        let from_phone = self.screen.as_ref().and_then(ScreenCapture::sound);
        let wanted = self.share_system_sound
            && self.screen.is_some()
            && (from_phone.is_some() || crate::system_audio_supported());
        if !wanted {
            self.system_sound_error = None;
            if let Some(sound) = self.system_sound.take() {
                sound.stop_capture().await;
                retract(self.call.as_ref(), StreamKind::ScreenShareAudio).await;
            }
            return;
        }
        if self.system_sound.is_some() {
            return;
        }
        let Some(call) = self.call.as_ref() else {
            return;
        };
        match SystemSound::start(call, from_phone).await {
            Ok(sound) => {
                self.system_sound = Some(sound);
                self.system_sound_error = None;
            }
            Err(err) => {
                warn!("sharing the system sound failed: {err:#}");
                let failure = err.downcast_ref::<CallFailure>().cloned();
                self.system_sound_error = Some((format!("{err:#}"), failure));
            }
        }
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

    /// Makes the receiving tasks match the roster: starts what is missing and
    /// stops what is gone. Safe to call often.
    fn sync_streams(&mut self) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let participants: Vec<_> = call
            .participants()
            .into_iter()
            .filter(|participant| !participant.is_local)
            .collect();
        let sharing = participants
            .iter()
            .filter(|p| p.streams.iter().any(|s| s.kind == StreamKind::ScreenShare))
            .map(|p| p.member_id.clone())
            .collect();
        self.shares.update(&sharing, Instant::now());
        // Tell the server which shares to send, before one can reach us.
        self.share_requests
            .retain(|member, _| participants.iter().any(|p| p.member_id == *member));
        for participant in &participants {
            let watched = self.shares.is_watched(&participant.member_id);
            if self
                .share_requests
                .insert(participant.member_id.clone(), watched)
                != Some(watched)
            {
                for (kind, demand) in share_watch::share_demands(watched) {
                    call.set_demand(&participant.member_id, kind, demand);
                }
            }
        }
        let mut wanted = HashSet::new();
        for participant in participants {
            let watched = self.shares.is_watched(&participant.member_id);
            for stream in participant.streams {
                if share_watch::receives(stream.kind, watched) {
                    wanted.insert((participant.member_id.clone(), stream.kind));
                }
            }
        }
        // One that has ended belongs to a connection that is gone. The stream may be there again.
        let gone: Vec<_> = self
            .remote
            .iter()
            .filter(|(key, task)| !wanted.contains(*key) || task.is_finished())
            .map(|(key, _)| key.clone())
            .collect();
        for (member, kind) in gone {
            self.stop_receiving(&member, kind);
        }
        for (member, kind) in wanted {
            self.start_receiving(&member, kind);
        }
    }

    fn start_receiving(&mut self, member: &str, kind: StreamKind) {
        if self.remote.contains_key(&(member.to_owned(), kind)) {
            return;
        }
        let Some(call) = self.call.as_ref() else {
            return;
        };
        // Not subscribed yet: the view changes again once it is.
        let Some(track) = call.remote_track(member, kind) else {
            return;
        };
        let key = (member.to_owned(), kind);
        match kind {
            StreamKind::Microphone | StreamKind::ScreenShareAudio => {
                let (Some(mut frames), Some(playback)) =
                    (track.audio_frames(), self.playback.as_ref())
                else {
                    return;
                };
                let mix: PlaybackMix = playback.mix();
                self.apply_volume(member, kind);
                // A shared sound plays beside the same person's voice.
                let queue = if kind == StreamKind::ScreenShareAudio {
                    pcm::screen_share_queue(member)
                } else {
                    member.to_owned()
                };
                // Meter point (b): the decoded frames of this track, after E2EE
                // decryption. Its existence tells that the track is subscribed.
                #[cfg(feature = "test-control")]
                let meter = crate::meter::remote(&queue);
                let task = tokio::spawn(async move {
                    let mut resampler = None;
                    while let Some(frame) = frames.next().await {
                        #[cfg(feature = "test-control")]
                        meter.record_i16(&frame.data);
                        let resampler =
                            resampler.get_or_insert_with(|| audio::resampler_for(&frame));
                        mix.push(&queue, &frame, resampler);
                    }
                    mix.remove(&queue);
                });
                self.remote.insert(key, task);
            }
            StreamKind::Camera | StreamKind::ScreenShare => {
                let source = if kind == StreamKind::Camera {
                    VideoSource::Camera
                } else {
                    VideoSource::ScreenShare
                };
                let user_id = call
                    .participants()
                    .into_iter()
                    .find(|p| p.member_id == member)
                    .map(|p| p.user_id)
                    .unwrap_or_default();
                let (video, wanted) = RemoteVideo::new(user_id);
                let task = tokio::spawn(receive_video(
                    move || track.video_frames(),
                    video.slot.clone(),
                    source,
                    wanted,
                    self.video_changed.clone(),
                ));
                self.video.insert((member.to_owned(), source), video);
                self.remote.insert(key, task);
                // A stream that came back goes on as it was asked for before.
                self.ask_for_video();
            }
        }
    }

    /// Tells the call server which videos to send, and how large: what is on
    /// the screen (see [`crate::video_demand`]).
    fn ask_for_video(&mut self) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        for ((member, source), video) in &mut self.video {
            if let Some(wanted) = video.changed() {
                debug!("video of {member} ({source:?}): {wanted:?}");
                let kind = match source {
                    VideoSource::Camera => StreamKind::Camera,
                    VideoSource::ScreenShare => StreamKind::ScreenShare,
                };
                call.set_demand(member, kind, wanted.demand());
            }
        }
    }

    fn stop_receiving(&mut self, member: &str, kind: StreamKind) {
        if let Some(task) = self.remote.remove(&(member.to_owned(), kind)) {
            task.abort();
        }
        #[cfg(feature = "test-control")]
        match kind {
            StreamKind::Microphone => crate::meter::remove_remote(member),
            StreamKind::ScreenShareAudio => {
                crate::meter::remove_remote(&pcm::screen_share_queue(member));
            }
            _ => {}
        }
        if let Some(playback) = &self.playback {
            match kind {
                StreamKind::Microphone => playback.mix().remove(member),
                StreamKind::ScreenShareAudio => {
                    playback.mix().remove(&pcm::screen_share_queue(member))
                }
                _ => {}
            }
        }
        let source = match kind {
            StreamKind::Camera => Some(VideoSource::Camera),
            StreamKind::ScreenShare => Some(VideoSource::ScreenShare),
            _ => None,
        };
        if let Some(source) = source {
            self.video.remove(&(member.to_owned(), source));
        }
    }

    fn view(&self) -> Option<CallSessionView> {
        let call = self.call.as_ref()?;
        let gone = self.lingering.gone(Instant::now());
        let mut participants = call.participants();
        participants.retain(|p| !gone.contains(&p.member_id));
        let status = call.status();
        let mut video: Vec<_> = self
            .video
            .iter()
            .map(|((member_id, source), video)| VideoStream {
                member_id: member_id.clone(),
                user_id: video.user_id.clone(),
                source: *source,
                slot: video.slot.clone(),
                is_local: false,
            })
            .collect();
        for (source, slot) in [
            (
                VideoSource::Camera,
                self.camera.as_ref().map(|camera| &camera.slot),
            ),
            (
                VideoSource::ScreenShare,
                self.screen.as_ref().map(|screen| &screen.preview),
            ),
        ] {
            let Some(slot) = slot else { continue };
            video.insert(
                0,
                VideoStream {
                    member_id: self.local_member.clone(),
                    user_id: participants
                        .iter()
                        .find(|p| p.is_local)
                        .map(|p| p.user_id.clone())
                        .unwrap_or_default(),
                    source,
                    slot: slot.clone(),
                    is_local: true,
                },
            );
        }
        let mut view = model::session_view(SessionInputs {
            room_id: &self.room_id,
            status: &status,
            local: &effective_audio(&self.local, self.agent),
            capturing: Capturing {
                // Switching cameras is not turning the camera off.
                camera: self.camera.is_some()
                    || self
                        .camera_start
                        .as_ref()
                        .is_some_and(|start| !matches!(start.purpose, Purpose::On)),
                screen: self.screen.is_some(),
            },
            participants: &participants,
            speaking: &self.speaking,
            video,
            encrypted: self.encrypted,
            keyed: &self.keyed,
            refused: &self.refused,
            verified_only: self.verified_only,
            talking_muted: self.reminder.shown(Instant::now())
                && model::status(&status) == crate::view::CallStatus::Connected
                && participants.iter().any(|p| !p.is_local),
            reactions: &self.reactions,
        });
        view.mic_problem = self.mic_problem();
        view.system_sound = if self.system_sound.is_some() {
            SystemSoundState::Sharing
        } else if let Some((why, failure)) = &self.system_sound_error {
            SystemSoundState::Failed {
                why: why.clone(),
                failure: failure.clone(),
            }
        } else {
            SystemSoundState::Off
        };
        view.watching = self.shares.members();
        if self.encrypted {
            view.missing_keys = model::missing_keys(&participants, &self.keyed);
        }
        view.ping_ms = self.ping_ms;
        view.direct = self.direct;
        view.unverified_device = self.unverified_device;
        if let Some(local) = view.participants.iter_mut().find(|p| p.is_local) {
            // The track is unmuted while a clip plays; our microphone is not.
            local.mic_muted = view.muted;
            local.speaking &= !view.muted;
        }
        view.notice = self
            .camera_notice
            .or(self.screen_notice)
            .or(self.notice)
            .or(self.key_notice);
        Some(view)
    }

    fn publish(&self) {
        if let Some(view) = self.view() {
            let _ = self.events.try_send(CallEvent::Session(Some(view)));
        }
    }

    async fn finish(mut self, leaving: Option<oneshot::Sender<()>>) {
        if let Some(ping) = self.ping.take() {
            ping.abort();
        }
        if let Some(start) = self.camera_start.take() {
            start.starting.cancel().await;
        }
        if let Some(camera) = self.camera.take() {
            camera.stop(self.call.as_ref()).await;
        }
        self.stop_screen_share().await;
        for (_, task) in self.remote.drain() {
            task.abort();
        }
        self.video.clear();
        #[cfg(feature = "test-control")]
        crate::meter::end_call();
        // Stop the devices before the network goes away.
        self.capture = None;
        self.playback = None;
        self.mic_pump.abort();

        let mut reason = crate::view::CallEndReason::Over;
        if let Some(call) = self.call.take() {
            // Why it ended, unless we are the ones leaving.
            if let RtcStatus::Ended(end) = call.status() {
                reason = model::end_reason(end);
                // It is leaving the room already. Nobody has to wait for that.
                drop(call);
            } else {
                call.leave().await;
            }
        }
        let ended_by_server = leaving.is_none();
        let event = if ended_by_server {
            let mut view = connecting_view(&self.room_id, self.direct, CallAudio::default());
            view.status = crate::view::CallStatus::Ended(reason);
            CallEvent::Session(Some(view))
        } else {
            CallEvent::Session(None)
        };
        let _ = self.events.try_send(event);
        if let Some(done) = leaving {
            let _ = done.send(());
        }
        // Closing the channel marks the handle as no longer running.
    }
}
