//! One running call: joins through the MatrixRTC SDK, runs the audio and
//! camera and screen pipelines and keeps the UI's view of the call up to date.
//!
//! The session is an actor. [`join`] does the slow part (slot, membership,
//! key exchange, SFU connection, devices) and returns a [`CallHandle`];
//! afterwards a single task owns everything and serves commands, SDK events
//! and roster changes, so no state needs locking.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::StreamExt as _;
use matrix_rtc_call::CallStatus as RtcStatus;
use matrix_rtc_call_sdk::{
    CallEvent as SdkEvent, LiveKitCall, LiveKitCallError, LiveKitCallOptions, SdkMatrixBackend,
};
use matrix_rtc_core::compat::MembershipFormat;
use matrix_rtc_core::{KeyRejection, RoomOptions, SlotEncryption, SlotState};
use matrix_rtc_matrix_sdk::MediaKeyTrust;
use matrix_rtc_transport::{MediaStreamKind, PublishOptions};
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::audio::{self, Capture, Playback, PlaybackMix, Processing};
use crate::camera;
use crate::failure::{CallBlock, CallFailure, CallNotice};
use crate::microphone::diagnosis::{self, MicAccess, OpenFailure, Watchdog};
use crate::microphone::{self, MicCommand};
use crate::model::{self, Capturing, LocalFlags, SessionInputs};
use crate::pcm;
use crate::ping;
use crate::reactions::{self, Reactions};
use crate::screen::{self, ScreenCapture};
use crate::share_quality;
use crate::share_watch::{self, ShareWatch};
use crate::soundboard::{self, ClipPlaying};
use crate::view::{
    AudioDevices, CallAudio, CallEvent, CallSessionView, ClipAudio, MediaDevice, MicProblem,
    ShareSource, SystemSoundState, VideoSource, VideoStream, VoiceSettings,
};

mod camera_track;
mod memberships;
mod remote_video;
mod system_sound;
use camera_track::CameraTrack;
use memberships::Memberships;
pub(crate) use remote_video::receive_video;
use remote_video::{RemoteVideo, convert};
use system_sound::SystemSound;

/// Where [`CallEvent`]s go.
pub type EventSink = async_channel::Sender<CallEvent>;

/// The slot of the room-wide call. MSC4143 slot ids are lowercase and the SDK
/// refuses anything else; in the pre-2026 format it sends this slot as Element
/// Call's `m.call#ROOM` by itself.
pub(crate) const SLOT_ID: &str = "m.call#room";
/// How often the microphone and the speakers are checked on: whether they
/// still work, and whether the system still lets us use the microphone.
const DEVICE_CHECK_EVERY: Duration = Duration::from_secs(1);
/// How long a call that ended by itself may take to leave the room: two requests, each with the
/// timeouts and the retry the backend gives it.
const LEAVE_WITHIN: Duration = Duration::from_secs(45);
const APPLICATION: &str = "m.call";

#[derive(Clone, Debug, Default)]
pub struct JoinOptions {
    /// Join in the pre-2026 Element Call format (membership as room state):
    /// only visible to Element Call builds that predate MSC4143's rewrite.
    pub legacy_format: bool,
    /// The room is a one-to-one chat: the call rings instead of notifying, and
    /// ends when it is declined, unanswered or the other person leaves.
    pub direct: bool,
    /// We are starting the call, so tell the room (MSC4075). Off when joining
    /// or answering one. The SDK stays quiet anyway if somebody is already in.
    pub announce: bool,
    /// What we start is a video call. The camera itself starts off, see
    /// [`CallHandle::set_camera`].
    pub video: bool,
    /// Device names from [`list_audio_devices`]; `None` is the system default.
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Persistent ID from [`list_camera_devices`]. Cameras start off.
    pub camera_device: Option<String>,
    /// The switches the call starts with, set before the microphone is
    /// published, so nothing is sent or played that should not be.
    pub audio: CallAudio,
    /// What runs on the microphone (echo cancellation, noise suppression,
    /// automatic gain).
    pub voice: VoiceSettings,
    /// How loud people play for us, by user ID and whether it is the sound of
    /// their screen share; at full volume who is not in it.
    pub volumes: HashMap<(String, bool), f32>,
    /// How loud the call plays on this device, 0 to 1.
    pub volume: f32,
    /// Send what the computer plays along with a screen share.
    pub share_system_sound: bool,
    /// Exchange media keys only with devices cross-signed by their owner, and
    /// only while this one is (MSC4153). Off: with every device of the call's
    /// members, as Element Web and Element Call do.
    pub verified_devices_only: bool,
}

enum Command {
    AgentAudio(CallAudio),
    SetMuted(bool),
    SetDeafened(bool),
    SetVoice(VoiceSettings),
    SetVolumes(HashMap<(String, bool), f32>),
    /// The whole call, for us.
    SetCallVolume(f32),
    /// A member's voice (`screen_share` false) or screen share volume, for us.
    SetVolume {
        member: String,
        screen_share: bool,
        volume: f32,
    },
    ScreenShare {
        source: Option<ShareSource>,
        smooth: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    StopScreenShare,
    ShareSystemSound(bool),
    /// Receive `member`'s screen share, or stop receiving it.
    WatchShare {
        member: String,
        watch: bool,
    },
    InputDevice {
        id: Option<String>,
        reply: oneshot::Sender<Result<()>>,
    },
    OutputDevice {
        id: Option<String>,
        reply: oneshot::Sender<Result<()>>,
    },
    Camera {
        on: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    CameraDevice {
        id: Option<String>,
        reply: oneshot::Sender<Result<()>>,
    },
    PlayClip {
        samples: Vec<f32>,
        local_gain: f32,
        reply: oneshot::Sender<Result<ClipPlaying>>,
    },
    StopClip,
    /// Raise (`true`) or lower our hand.
    Hand {
        raised: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    React {
        emoji: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Leave(oneshot::Sender<()>),
}

/// Control of a running call. Cheap to clone.
#[derive(Clone)]
pub struct CallHandle {
    room_id: String,
    commands: async_channel::Sender<Command>,
}

impl CallHandle {
    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// False once the call has ended for any reason.
    pub fn is_running(&self) -> bool {
        !self.commands.is_closed()
    }

    pub fn agent_audio(&self, mask: CallAudio) -> Result<()> {
        self.send(Command::AgentAudio(mask))
    }

    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.send(Command::SetMuted(muted))
    }

    /// Deafening silences everybody locally.
    pub fn set_deafened(&self, deafened: bool) -> Result<()> {
        self.send(Command::SetDeafened(deafened))
    }

    /// Switches the microphone processing while the call runs.
    pub fn set_voice_settings(&self, voice: VoiceSettings) -> Result<()> {
        self.send(Command::SetVoice(voice))
    }

    /// Replaces [`JoinOptions::volumes`].
    pub fn set_volumes(&self, volumes: HashMap<(String, bool), f32>) -> Result<()> {
        self.send(Command::SetVolumes(volumes))
    }

    /// Plays the whole call at `volume` (0 to 1) on this device only.
    pub fn set_volume(&self, volume: f32) -> Result<()> {
        self.send(Command::SetCallVolume(volume))
    }

    /// Plays `member`'s voice, or with `screen_share` their screen share, at
    /// `volume` (0 to 1) on this device only, whatever is set for the person.
    /// Nothing is sent.
    pub fn set_participant_volume(
        &self,
        member: String,
        screen_share: bool,
        volume: f32,
    ) -> Result<()> {
        self.send(Command::SetVolume {
            member,
            screen_share,
            volume,
        })
    }

    /// Shares `source`, or the default screen (on Wayland: the one picked in
    /// the desktop portal).
    /// Shares `source`, with twice the frames if the motion is to be `smooth`.
    pub async fn start_screen_share(
        &self,
        source: Option<ShareSource>,
        smooth: bool,
    ) -> Result<()> {
        self.request(|reply| Command::ScreenShare {
            source,
            smooth,
            reply,
        })
        .await
    }

    pub fn stop_screen_share(&self) -> Result<()> {
        self.send(Command::StopScreenShare)
    }

    /// Whether a screen share sends the system sound too, now and for the
    /// next share of this call.
    pub fn set_share_system_sound(&self, on: bool) -> Result<()> {
        self.send(Command::ShareSystemSound(on))
    }

    /// Starts or stops watching `member`'s screen share. Until we watch it, it
    /// is neither downloaded nor played. The choice holds while that share
    /// runs.
    pub fn watch_screen_share(&self, member: String, watch: bool) -> Result<()> {
        self.send(Command::WatchShare { member, watch })
    }

    pub async fn set_input_device(&self, id: Option<String>) -> Result<()> {
        self.request(|reply| Command::InputDevice { id, reply })
            .await
    }

    pub async fn set_output_device(&self, id: Option<String>) -> Result<()> {
        self.request(|reply| Command::OutputDevice { id, reply })
            .await
    }

    pub async fn set_camera(&self, on: bool) -> Result<()> {
        if on {
            // The permission dialog must not block other call commands.
            camera::request_permission().await?;
        }
        self.request(|reply| Command::Camera { on, reply }).await
    }

    pub async fn set_camera_device(&self, id: Option<String>) -> Result<()> {
        self.request(|reply| Command::CameraDevice { id, reply })
            .await
    }

    /// Plays a soundboard clip into the call, mixed into the microphone,
    /// and to us on the call's speakers.
    pub async fn play_clip(&self, clip: ClipAudio) -> Result<ClipPlaying> {
        let samples =
            soundboard::prepare_clip(&clip.samples, clip.channels, clip.sample_rate, clip.volume);
        let local_gain = f32::from(clip.local_volume.min(100)) / 100.0;
        self.request(|reply| Command::PlayClip {
            samples,
            local_gain,
            reply,
        })
        .await
    }

    /// Ends the soundboard clip that is playing, for everybody.
    pub fn stop_clip(&self) -> Result<()> {
        self.send(Command::StopClip)
    }

    /// Raises or lowers our hand. The roster shows it once the SDK took it.
    pub async fn set_hand_raised(&self, raised: bool) -> Result<()> {
        self.request(|reply| Command::Hand { raised, reply }).await
    }

    /// Reacts with `emoji`. Our tile shows it once it comes back from the room.
    pub async fn send_reaction(&self, emoji: String) -> Result<()> {
        self.request(|reply| Command::React { emoji, reply }).await
    }

    /// Leaves and waits until the membership is gone from the room.
    pub async fn leave(&self) {
        let (done, wait) = oneshot::channel();
        if self.commands.send(Command::Leave(done)).await.is_ok() {
            let _ = wait.await;
        }
    }

    fn send(&self, command: Command) -> Result<()> {
        self.commands
            .try_send(command)
            .map_err(|_| anyhow::Error::new(CallFailure::CallEnded))
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T>>) -> Command,
    ) -> Result<T> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| anyhow::Error::new(CallFailure::CallEnded))?;
        response
            .await
            .map_err(|_| anyhow::Error::new(CallFailure::CallEnded))?
    }
}

/// Microphones and speakers; call from a blocking thread.
pub fn list_audio_devices() -> Result<AudioDevices> {
    audio::list_devices()
}

pub async fn list_camera_devices() -> Result<Vec<MediaDevice>> {
    camera::list_devices().await
}

async fn start_capture(
    track: Arc<dyn matrix_rtc_transport::LocalTrackHandle>,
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

/// Screens and windows that can be shared; call from a blocking thread.
pub fn list_share_sources() -> Vec<ShareSource> {
    screen::list_sources()
}

/// What every call is joined with. Its HTTP client, for the tokens of the media server, is shared:
/// making one reads the certificates of the system, and its connections can be used again.
static CALL_OPTIONS: LazyLock<LiveKitCallOptions> = LazyLock::new(|| LiveKitCallOptions {
    http: Some(Default::default()),
    ..LiveKitCallOptions::default()
});

/// Opens the microphone and the speakers; blocks until the system has answered.
fn open_devices(
    input: Option<&str>,
    output: Option<&str>,
    processing: &Processing,
    frames: async_channel::Sender<matrix_rtc_transport::AudioFrame>,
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
    // Read by the backend whenever a key is sent or received; set before the
    // first one.
    matrix_rtc_matrix_sdk::set_media_key_trust(if options.verified_devices_only {
        MediaKeyTrust::VerifiedOnly
    } else {
        MediaKeyTrust::AllDevices
    });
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
    let devices = tokio::task::spawn_blocking({
        let (input, output) = (options.input_device.clone(), options.output_device.clone());
        let (processing, frames) = (processing.clone(), frames_tx.clone());
        move || open_devices(input.as_deref(), output.as_deref(), &processing, frames)
    });
    let memberships = Memberships::install(&room_id);
    let joined = LiveKitCall::join(
        &room,
        LiveKitCallOptions {
            slot_id: SLOT_ID.to_owned(),
            application: APPLICATION.to_owned(),
            format,
            kind: model::call_kind(options.direct, options.announce, options.video),
            ..CALL_OPTIONS.clone()
        },
    )
    .await;
    if joined.is_err() {
        matrix_rtc_matrix_sdk::forget_rtc_transports();
    }
    let call = joined.map_err(describe_join_error)?;
    info!(room = %room_id, "joined the call");

    let local_member = call.membership_id().to_owned();
    // Off in a room that is not encrypted.
    let encrypted = call.session().room().e2ee_manager().enabled();
    let mut notice = None;
    #[cfg(feature = "test-control")]
    tokio::spawn(crate::meter::log_while_in_call(crate::meter::begin_call()));

    let microphone = call.publish(PublishOptions::microphone());
    let (mic, devices) = tokio::join!(microphone, devices);
    let mic = mic.context(CallFailure::PublishMicrophone)?;
    let (capture, playback) = devices.context("opening the audio devices was interrupted")?;
    if options.audio.muted
        && let Err(err) = mic.set_muted(true)
    {
        debug!("muting the published microphone failed: {err}");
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
    let (mic_commands, mic_pump) = microphone::spawn(
        mic,
        frames_rx,
        playback.as_ref().map(Playback::mix),
        options.audio,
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
        memberships,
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
        camera: None,
        camera_notice: None,
        screen_notice: None,
    };
    tokio::spawn(actor.run(commands_rx));
    Ok(CallHandle {
        room_id,
        commands: commands_tx,
    })
}

fn connecting_view(room_id: &str, direct: bool, audio: CallAudio) -> CallSessionView {
    CallSessionView {
        room_id: room_id.to_owned(),
        direct,
        status: crate::view::CallStatus::Connecting,
        muted: audio.muted,
        deafened: audio.deafened,
        camera_on: false,
        screen_sharing: false,
        system_sound: SystemSoundState::Off,
        watching: HashSet::new(),
        encrypted: true,
        participants: Vec::new(),
        video: Vec::new(),
        notice: None,
        mic_problem: None,
        missing_keys: 0,
        unverified_device: false,
        ping_ms: None,
    }
}

/// MSC4143 counts nobody as in the call until a slot is open, so open it when
/// we are the first. Starting a call needs the power level to write
/// `m.rtc.slot` state, which only admins have by default.
async fn ensure_slot(room: &matrix_sdk::Room, format: MembershipFormat) -> Result<()> {
    if format != MembershipFormat::Msc {
        return Ok(());
    }
    let client =
        matrix_rtc_call::RtcClient::new(Arc::new(SdkMatrixBackend::new(room.client().clone())));
    let rtc_room = client
        .room(room.room_id().to_string(), RoomOptions { format })
        .await
        .map_err(|err| CallFailure::RoomStateUnreadable(err.to_string()))?;
    rtc_room.seeded().await;
    let result = if slot_needs_opening(rtc_room.slot_state(SLOT_ID).await.as_ref()) {
        let encrypted = room
            .latest_encryption_state()
            .await
            .is_ok_and(|state| state.is_encrypted());
        let encryption = encrypted.then(|| SlotEncryption {
            encryption_type: "m.per_member".to_owned(),
            extra: Default::default(),
        });
        rtc_room
            .open_slot(SLOT_ID, APPLICATION, encryption)
            .await
            .map_err(|err| {
                debug!("opening the call slot failed: {err}");
                anyhow::Error::new(CallFailure::Denied(CallBlock::Start))
            })
    } else {
        Ok(())
    };
    // Detach this temporary view of the room; the call opens its own.
    rtc_room.close().await;
    result
}

/// Whether the slot has to be opened before joining. The SDK reports a slot
/// nobody ever opened as `Closed`, not as unknown, so only an open one can be
/// left alone.
fn slot_needs_opening(state: Option<&SlotState>) -> bool {
    !state.is_some_and(|state| state.open().is_some())
}

fn describe_join_error(error: LiveKitCallError) -> anyhow::Error {
    let text = error.to_string();
    warn!("joining the call failed: {text}");
    if text.contains("no LiveKit") || text.contains("transport") && text.contains("advertis") {
        CallFailure::NoCallService.into()
    } else {
        CallFailure::JoinFailed(text).into()
    }
}

struct Screen {
    capture: ScreenCapture,
}

/// Takes one of our own publications down through the engine. That is what
/// drops the stream from our roster entry, which the call controls read; the
/// track handle's own `unpublish` leaves the roster showing the stream for the
/// rest of the call. A failure is only logged: the capture is gone either way.
async fn retract(call: Option<&LiveKitCall>, kind: MediaStreamKind, what: &str) {
    let Some(call) = call else {
        return;
    };
    if let Err(err) = call.engine().unpublish(kind).await {
        debug!("unpublishing {what} failed: {err}");
    }
}

// Keep requested audio separate so an intervening push-to-talk release or
// manual mute survives the end of dictation.
fn effective_audio(requested: &LocalFlags, mask: CallAudio) -> LocalFlags {
    LocalFlags {
        muted: requested.muted || mask.muted,
        deafened: requested.deafened || mask.deafened,
    }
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

struct Actor {
    room_id: String,
    /// Taken when leaving, since leaving consumes the call.
    /// See [`CallSessionView::direct`].
    direct: bool,
    call: Option<LiveKitCall>,
    /// Whose memberships outlast a lapse.
    memberships: Memberships,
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
    /// The emoji on the tiles.
    reactions: Reactions,
    /// Whether the call's media is end-to-end encrypted.
    encrypted: bool,
    /// The members whose media key has reached us.
    keyed: HashSet<String>,
    /// Why the last media key for each member was refused, until one of
    /// theirs is taken.
    refused: HashMap<String, KeyRejection>,
    /// Media keys are only exchanged with verified devices.
    verified_only: bool,
    /// See [`CallSessionView::unverified_device`].
    unverified_device: bool,
    /// The last measured round trip to the call server.
    ping_ms: Option<u32>,
    /// A measurement under way.
    ping: Option<JoinHandle<Option<u32>>>,
    processing: Processing,
    input_device: Option<String>,
    output_device: Option<String>,
    frames_tx: async_channel::Sender<matrix_rtc_transport::AudioFrame>,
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
    remote: HashMap<(String, MediaStreamKind), JoinHandle<()>>,
    video: HashMap<(String, VideoSource), RemoteVideo>,
    /// What we want of one of them changed.
    video_changed: Arc<Notify>,
    screen: Option<Screen>,
    /// The switch "Share system sound".
    share_system_sound: bool,
    system_sound: Option<SystemSound>,
    /// Why the current share has no sound although the switch is on.
    system_sound_error: Option<(String, Option<CallFailure>)>,
    camera_device: Option<String>,
    camera: Option<CameraTrack>,
    camera_notice: Option<CallNotice>,
    /// Why our screen share ended by itself.
    screen_notice: Option<CallNotice>,
}

impl Actor {
    async fn run(mut self, commands: async_channel::Receiver<Command>) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let mut sdk_events = call.subscribe_call_events();
        let mut roster = call.subscribe_participants();
        let mut status = call.subscribe_status();
        self.sync_streams();
        self.note_lingering();
        self.publish();

        let mut device_check = tokio::time::interval(DEVICE_CHECK_EVERY);
        device_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ping_due = tokio::time::interval(ping::EVERY);
        ping_due.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let video_changed = self.video_changed.clone();

        let mut leaving: Option<oneshot::Sender<()>> = None;
        loop {
            let gone_at = self.lingering.next_change(Instant::now());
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
                event = sdk_events.recv() => match event {
                    Ok(event) => self.sdk_event(event),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        self.sync_streams();
                        self.publish();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                changed = roster.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    self.sync_streams();
                    self.note_lingering();
                    self.publish();
                }
                changed = status.changed() => {
                    if changed.is_err() || self.status_ended(&status) {
                        break;
                    }
                    self.note_lingering();
                    self.publish();
                }
                () = video_changed.notified() => self.ask_for_video(),
                _ = device_check.tick() => {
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
                () = async {
                    match self.screen.as_mut() {
                        Some(screen) => screen.capture.failed().await,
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
        let session = call.session();
        self.ping = Some(tokio::spawn(async move {
            let stats = tokio::time::timeout(ping::TIMEOUT, session.room().get_stats())
                .await
                .ok()?
                .ok()?;
            ping::ping_ms(&[
                ping::round_trips(&stats.publisher_stats),
                ping::round_trips(&stats.subscriber_stats),
            ])
        }));
    }

    /// Notes who has lost their media connection (#38), and whose media arrives (#909).
    fn note_lingering(&mut self) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let connected = model::status(&call.status()) == crate::view::CallStatus::Connected;
        let participants = call.participants();
        self.lingering
            .update(&participants, connected, Instant::now());
        if let Some(sending) = model::sending(&participants, connected) {
            self.memberships.set_sending(sending);
        }
    }

    fn status_ended(&self, status: &watch::Receiver<RtcStatus>) -> bool {
        matches!(&*status.borrow(), RtcStatus::Ended { .. })
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::AgentAudio(mask) => {
                self.agent = mask;
                let flags = effective_audio(&self.local, mask);
                let _ = self.mic_commands.try_send(MicCommand::Mute(flags.muted));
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
                let _ = self
                    .mic_commands
                    .try_send(MicCommand::Mute(muted || self.agent.muted));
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
                let result = self.set_camera(on).await;
                let _ = reply.send(result);
                self.publish();
            }
            Command::CameraDevice { id, reply } => {
                let result = self.switch_camera(id).await;
                let _ = reply.send(result);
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
        let result = if raised {
            call.raise_hand().await
        } else {
            call.lower_hand().await
        };
        result.map_err(|error| {
            warn!("changing the raised hand failed: {error}");
            let reaction = match &error {
                LiveKitCallError::Reaction(reaction) => Some(reaction),
                _ => None,
            };
            model::hand_failure(raised, reaction, &error).into()
        })
    }

    async fn react(&self, emoji: &str) -> Result<()> {
        let call = self.call.as_ref().context(CallFailure::CallEnded)?;
        let name = reactions::reaction_name(emoji);
        let Err(error) = call.send_reaction(emoji, name).await else {
            return Ok(());
        };
        warn!("sending a reaction failed: {error}");
        let reaction = match &error {
            LiveKitCallError::Reaction(reaction) => Some(reaction),
            _ => None,
        };
        match reactions::reaction_failure(reaction, &error) {
            Some(failure) => Err(failure.into()),
            None => Ok(()),
        }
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
    fn apply_volume(&self, member: &str, kind: MediaStreamKind) {
        let screen_share = match kind {
            MediaStreamKind::Microphone => false,
            MediaStreamKind::ScreenShareAudio => true,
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
                matches!(
                    kind,
                    MediaStreamKind::Microphone | MediaStreamKind::ScreenShareAudio
                )
            })
            .cloned()
            .collect();
        for (member, kind) in sounds {
            self.stop_receiving(&member, kind);
        }
        self.sync_streams();
    }

    async fn set_camera(&mut self, on: bool) -> Result<()> {
        self.camera_notice = None;
        if on && self.camera.is_none() {
            let call = self.call.as_ref().context(CallFailure::CallEnded)?;
            self.camera = Some(CameraTrack::start(call, self.camera_device.as_deref()).await?);
        } else if !on && let Some(camera) = self.camera.take() {
            camera.stop(self.call.as_ref()).await;
        }
        Ok(())
    }

    async fn switch_camera(&mut self, id: Option<String>) -> Result<()> {
        if self.camera_device == id {
            return Ok(());
        }
        if self.camera.is_some() {
            self.set_camera(false).await?;
            let old = std::mem::replace(&mut self.camera_device, id);
            if let Err(error) = self.set_camera(true).await {
                self.camera_device = old;
                if let Err(restore) = self.set_camera(true).await {
                    warn!("could not restore the previous camera: {restore:#}");
                    self.camera_notice = Some(CallNotice::PreviousCameraNotRestarted);
                }
                return Err(error);
            }
        } else {
            self.camera_device = id;
        }
        Ok(())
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
                self.screen = Some(Screen { capture });
                self.sync_system_sound().await;
                Ok(())
            }
            Err(err) => {
                retract(Some(call), MediaStreamKind::ScreenShare, "the screen share").await;
                Err(err)
            }
        }
    }

    async fn stop_screen_share(&mut self) {
        if let Some(Screen { capture }) = self.screen.take() {
            drop(capture);
            retract(
                self.call.as_ref(),
                MediaStreamKind::ScreenShare,
                "the screen share",
            )
            .await;
        }
        self.sync_system_sound().await;
    }

    /// Publishes or retracts the system sound to match the switch and the
    /// share. A failure leaves the share without sound.
    async fn sync_system_sound(&mut self) {
        let from_phone = self
            .screen
            .as_ref()
            .and_then(|screen| screen.capture.sound());
        let wanted = self.share_system_sound
            && self.screen.is_some()
            && (from_phone.is_some() || crate::system_audio_supported());
        if !wanted {
            self.system_sound_error = None;
            if let Some(sound) = self.system_sound.take() {
                sound.stop(self.call.as_ref()).await;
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

    fn sdk_event(&mut self, event: SdkEvent) {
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
            SdkEvent::StreamStarted { member_id, kind } => {
                self.start_receiving(&member_id, kind);
            }
            SdkEvent::StreamStopped { member_id, kind } => {
                self.stop_receiving(&member_id, kind);
            }
            SdkEvent::Reaction {
                member_id, emoji, ..
            } => self.reactions.receive(&member_id, &emoji, Instant::now()),
            _ => {}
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
            .filter(|p| {
                p.streams
                    .iter()
                    .any(|s| s.kind == MediaStreamKind::ScreenShare)
            })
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
                for (kind, constraints) in share_watch::share_constraints(watched) {
                    call.set_constraints(&participant.member_id, kind, constraints);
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
        let gone: Vec<_> = self
            .remote
            .keys()
            .filter(|key| !wanted.contains(*key))
            .cloned()
            .collect();
        for (member, kind) in gone {
            self.stop_receiving(&member, kind);
        }
        for (member, kind) in wanted {
            self.start_receiving(&member, kind);
        }
    }

    fn start_receiving(&mut self, member: &str, kind: MediaStreamKind) {
        if member == self.local_member
            || !share_watch::receives(kind, self.shares.is_watched(member))
            || self.remote.contains_key(&(member.to_owned(), kind))
        {
            return;
        }
        let Some(call) = self.call.as_ref() else {
            return;
        };
        // Not subscribed yet: a later roster change or event retries.
        let Some(track) = call.remote_track(member, kind) else {
            return;
        };
        let key = (member.to_owned(), kind);
        match kind {
            MediaStreamKind::Microphone | MediaStreamKind::ScreenShareAudio => {
                let (Some(mut frames), Some(playback)) =
                    (track.audio_frames(), self.playback.as_ref())
                else {
                    return;
                };
                let mix: PlaybackMix = playback.mix();
                self.apply_volume(member, kind);
                // A shared sound plays beside the same person's voice.
                let queue = if kind == MediaStreamKind::ScreenShareAudio {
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
            MediaStreamKind::Camera | MediaStreamKind::ScreenShare => {
                let source = if kind == MediaStreamKind::Camera {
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
            _ => {}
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
                    VideoSource::Camera => MediaStreamKind::Camera,
                    VideoSource::ScreenShare => MediaStreamKind::ScreenShare,
                };
                call.set_constraints(member, kind, wanted.constraints());
            }
        }
    }

    fn stop_receiving(&mut self, member: &str, kind: MediaStreamKind) {
        if let Some(task) = self.remote.remove(&(member.to_owned(), kind)) {
            task.abort();
        }
        #[cfg(feature = "test-control")]
        match kind {
            MediaStreamKind::Microphone => crate::meter::remove_remote(member),
            MediaStreamKind::ScreenShareAudio => {
                crate::meter::remove_remote(&pcm::screen_share_queue(member));
            }
            _ => {}
        }
        if let Some(playback) = &self.playback {
            match kind {
                MediaStreamKind::Microphone => playback.mix().remove(member),
                MediaStreamKind::ScreenShareAudio => {
                    playback.mix().remove(&pcm::screen_share_queue(member))
                }
                _ => {}
            }
        }
        let source = match kind {
            MediaStreamKind::Camera => Some(VideoSource::Camera),
            MediaStreamKind::ScreenShare => Some(VideoSource::ScreenShare),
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
                self.screen.as_ref().map(|screen| &screen.capture.preview),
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
                camera: self.camera.is_some(),
                screen: self.screen.is_some(),
            },
            participants: &participants,
            speaking: &self.speaking,
            video,
            encrypted: self.encrypted,
            keyed: &self.keyed,
            refused: &self.refused,
            verified_only: self.verified_only,
            reactions: &self.reactions,
        });
        view.camera_on = self.camera.is_some();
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
            local.camera_on = view.camera_on;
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
            if let RtcStatus::Ended { reason: end } = call.status() {
                reason = model::end_reason(&end);
                tokio::spawn(let_go_once_left(call));
            } else if let Err(err) = call.leave().await {
                debug!("leaving the call reported: {err}");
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

/// Drops a call that ended by itself (declined, unanswered, or the other person hung up) once it
/// has left the room.
///
/// The SDK says that it ended before it sends the leave, and sends it from a task that dies with
/// the call. Dropped at once, the delayed leave (the homeserver's, for a client that is gone)
/// stayed armed, and half a minute later took us out of the next call in the same room.
async fn let_go_once_left(call: LiveKitCall) {
    // Until that task has the lock of the call, which it keeps for the whole leave. Asking for the
    // members needs the same lock.
    tokio::time::sleep(Duration::from_millis(100)).await;
    if tokio::time::timeout(LEAVE_WITHIN, call.member_count())
        .await
        .is_err()
    {
        warn!("the call that ended has not left the room in time");
    }
    if let Err(err) = call.leave().await {
        debug!("letting go of the call reported: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Joining fails before anything else happens when the SDK does not
    /// accept the slot id, which made every call fail.
    #[test]
    fn the_room_slot_id_is_one_the_sdk_accepts() {
        matrix_rtc_core::validate_slot_id(SLOT_ID, APPLICATION).unwrap();
    }

    #[test]
    fn a_slot_nobody_opened_is_opened_before_joining() {
        // The SDK answers `Closed` for an unknown slot once the room's slot
        // state is known; treating that as "exists" meant nobody could start
        // a call.
        assert!(slot_needs_opening(Some(&SlotState::Closed)));
        assert!(slot_needs_opening(None));
    }
}
