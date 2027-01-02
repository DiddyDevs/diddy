//! Plain-data call state handed to the UI.
//!
//! Nothing here depends on LiveKit, Matrix or GPUI, so every build of the
//! workspace (with or without the `livekit` feature) shares these types.

use crate::failure::{CallBlock, CallFailure, CallNotice};
use crate::video::Planar;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use web_time::{Duration, Instant};

/// A decoded video frame in BGRA byte order (what GPUI's `RenderImage` wants).
#[derive(Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// What the picture is to be made of instead, in the size above. Only for a viewer that said
    /// it can, see [`FrameSlot::accept_planes`].
    pub planes: Option<Arc<dyn Planar>>,
    /// Where the picture is instead, if the browser copies it to the window itself.
    #[cfg(target_family = "wasm")]
    pub canvas: Option<crate::session::Canvas>,
}

impl VideoFrame {
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Self {
        Self {
            width,
            height,
            bgra,
            planes: None,
            #[cfg(target_family = "wasm")]
            canvas: None,
        }
    }
}

/// How large a video is on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Drawn {
    /// The box the picture goes into, in pixels of the screen.
    pub width: u32,
    pub height: u32,
    /// The picture fills the box and is cut off, instead of fitting into it.
    pub fills: bool,
}

/// Holds the newest frame of one video track.
///
/// Frames arrive faster than the UI paints, so instead of queueing them the
/// media thread overwrites the slot and the UI polls it: memory stays bounded
/// no matter how slow the UI is. Nothing is prepared that nobody asked for.
#[derive(Clone, Default)]
pub struct FrameSlot {
    inner: Arc<Mutex<SlotState>>,
}

/// A viewer that waits for a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub drawn: Drawn,
    /// When it last asked.
    pub at: Instant,
    /// Another one than before: nothing it was given is still there.
    pub viewer: u32,
}

#[derive(Default)]
struct SlotState {
    requested: Option<Request>,
    /// Counts the viewers that went away.
    viewer: u32,
    frame: Option<VideoFrame>,
    /// The viewer converts planes itself.
    planes: bool,
    /// The frame came after [`FrameSlot::take_news`] was last asked.
    news: bool,
    /// Told about every request.
    media: Option<Arc<dyn Fn() + Send + Sync>>,
    /// When a viewer last asked for a frame, until the viewer went away.
    looked: Option<Instant>,
}

impl FrameSlot {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces the stored frame.
    pub fn publish(&self, frame: VideoFrame) {
        let mut state = self.lock();
        state.requested = None;
        state.frame = Some(frame);
        state.news = true;
    }

    /// Stores the frame prepared for `request`. One that came meanwhile, for
    /// another size, goes on waiting; what a viewer asked for who has gone
    /// away is dropped.
    #[cfg(any(feature = "livekit", target_family = "wasm", test))]
    pub(crate) fn answer(&self, request: Request, frame: VideoFrame) {
        let mut state = self.lock();
        if state.viewer != request.viewer {
            return;
        }
        if state.requested == Some(request) {
            state.requested = None;
        }
        state.frame = Some(frame);
        state.news = true;
    }

    /// Whether a frame came that nobody has painted, once for each: one that
    /// nobody takes, because its tile is scrolled away, is no reason to go on
    /// painting.
    pub fn take_news(&self) -> bool {
        let mut state = self.lock();
        std::mem::take(&mut state.news) && state.frame.is_some()
    }

    /// Asks for the next frame, for a picture that is `drawn` like this. Only
    /// what is on screen asks: a stream nobody asks for is not even received.
    pub fn request(&self, drawn: Drawn) {
        let media = {
            let mut state = self.lock();
            let at = Instant::now();
            state.looked = Some(at);
            state.requested = Some(Request {
                drawn,
                at,
                viewer: state.viewer,
            });
            state.media.clone()
        };
        if let Some(media) = media {
            media();
        }
    }

    /// Says whether the viewer's graphics card converts the planes of a picture, so that it can be
    /// handed over as the decoder made it.
    pub fn accept_planes(&self, accept: bool) {
        self.lock().planes = accept;
    }

    #[cfg(any(feature = "livekit", test))]
    pub(crate) fn accepts_planes(&self) -> bool {
        self.lock().planes
    }

    /// Transfer the pixel buffer to the single call stage. It caches the
    /// painted image for redraws, so the slot needs no second copy.
    pub fn take_latest(&self) -> Option<VideoFrame> {
        self.lock().frame.take()
    }

    /// Drops the stored frame and stops further ones from being prepared until
    /// a viewer asks again. For a viewer that goes away without closing the
    /// stream: the buffer is megapixels of BGRA, or still belongs to the decoder.
    pub fn release(&self) {
        let mut state = self.lock();
        state.requested = None;
        state.frame = None;
        state.planes = false;
        state.looked = None;
        state.viewer = state.viewer.wrapping_add(1);
    }

    /// Whether a viewer asked for a frame in the last `time`: what is on screen does, again and
    /// again.
    pub fn looked_at_within(&self, time: Duration) -> bool {
        self.lock().looked.is_some_and(|at| at.elapsed() <= time)
    }

    /// Skip preparing frames until a viewer asks for another one: nobody is
    /// painting this stream when it does not.
    #[cfg(any(feature = "livekit", test))]
    pub(crate) fn requested(&self) -> bool {
        self.lock().requested.is_some()
    }

    /// The request no frame was prepared for yet.
    #[cfg(any(feature = "livekit", target_family = "wasm", test))]
    pub(crate) fn request_waiting(&self) -> Option<Request> {
        self.lock().requested
    }

    /// Calls `media` for every request from now on, and for one that waits
    /// already.
    #[cfg(any(feature = "livekit", target_family = "wasm", test))]
    pub(crate) fn on_request(&self, media: impl Fn() + Send + Sync + 'static) {
        let media = Arc::new(media);
        let waiting = {
            let mut state = self.lock();
            state.media = Some(media.clone());
            state.requested.is_some()
        };
        if waiting {
            media();
        }
    }

    /// Whether two handles refer to the same track.
    pub fn same_as(&self, other: &FrameSlot) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl std::fmt::Debug for FrameSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameSlot")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VideoSource {
    Camera,
    ScreenShare,
}

/// A video track the UI can render.
#[derive(Clone, Debug)]
pub struct VideoStream {
    /// Roster key of the participant (`member.id`).
    pub member_id: String,
    pub user_id: String,
    pub source: VideoSource,
    pub slot: FrameSlot,
    pub is_local: bool,
}

/// One row in the call panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallParticipant {
    /// Roster key (`member.id`): unique per join, so a user on two devices
    /// shows twice.
    pub member_id: String,
    pub user_id: String,
    pub device_id: Option<String>,
    pub is_local: bool,
    /// Their media connection works (as opposed to only being listed in the
    /// room, e.g. while their SFU is unreachable).
    pub connected: bool,
    pub speaking: bool,
    pub mic_muted: bool,
    pub camera_on: bool,
    pub screen_sharing: bool,
    pub hand_raised: bool,
    /// The emoji they just reacted with, while it shows.
    pub reaction: Option<String>,
    /// Why we cannot hear or see them, if we cannot: the tile says so and
    /// shows the avatar instead of video.
    pub key_problem: Option<KeyProblem>,
}

/// Why we cannot hear or see a participant of an encrypted call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyProblem {
    /// Their media does not decrypt: their key has not reached us, or it
    /// does not fit what they send.
    Undecryptable,
    /// They send unencrypted media into an encrypted call, which is not
    /// played.
    NotEncrypted,
    /// Their key arrived and was refused because their device is not
    /// verified, while calls only exchange keys with verified devices
    /// (Settings → Calls).
    NotVerified,
    /// Their key arrived and was refused although unverified devices are
    /// accepted: we verified them, and their identity changed since or they
    /// joined from a device they did not verify.
    NotTrusted,
    /// Their key arrived and failed the other checks: sent in cleartext, or by
    /// another device than the one in the call.
    Refused,
}

impl KeyProblem {
    /// Their key arrived and we turned it down, as opposed to one that is
    /// missing or does not work.
    pub fn is_refusal(self) -> bool {
        matches!(self, Self::NotVerified | Self::NotTrusted | Self::Refused)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallStatus {
    /// Fetching credentials and connecting to the media server.
    Connecting,
    /// A one-to-one call we started, still waiting for the other person to
    /// pick up. Leaving cancels the ring.
    Ringing,
    Connected,
    /// Signalling or media is down and being restored.
    Reconnecting,
    /// The call ended without the user leaving it.
    Ended(CallEndReason),
}

/// The microphone and sound switches of a call, also what a join starts with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallAudio {
    /// The microphone is off.
    pub muted: bool,
    /// Everybody else is silenced.
    pub deafened: bool,
}

/// How hard noise suppression works. Standard comes last because
/// `#[serde(other)]` has to: unknown values (from a newer version) load as it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoiseSuppressionLevel {
    /// RNNoise instead of libwebrtc's suppression: also keyboard clicks, music
    /// and loud room noise.
    Strong,
    /// libwebrtc's noise suppression: steady background noise.
    #[default]
    #[serde(other)]
    Standard,
}

/// The microphone processing chosen in Settings → Calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceSettings {
    /// "Voice processing": echo cancellation, noise suppression and
    /// automatic gain, for calls on speakers instead of headphones.
    pub voice_processing: bool,
    /// "Echo cancellation": what comes out of the speakers is taken out of the
    /// microphone, also while voice processing is off.
    pub echo_cancellation: bool,
    /// "Noise suppression": background noise is removed, also while voice
    /// processing is off.
    pub noise_suppression: bool,
    /// "Noise suppression strength", while noise suppression is on.
    pub noise_suppression_level: NoiseSuppressionLevel,
    /// "Automatic mic volume": a quiet microphone is raised, also while voice
    /// processing is off.
    pub automatic_gain: bool,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            voice_processing: false,
            echo_cancellation: true,
            noise_suppression: true,
            noise_suppression_level: NoiseSuppressionLevel::Standard,
            automatic_gain: true,
        }
    }
}

/// What libwebrtc's audio processing module runs on the microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessingConfig {
    pub echo_cancellation: bool,
    pub gain_control: bool,
    pub high_pass_filter: bool,
    pub noise_suppression: bool,
    /// RNNoise runs on the microphone before the processing module.
    pub denoiser: bool,
}

impl VoiceSettings {
    pub fn processing(self) -> ProcessingConfig {
        let suppress = self.suppresses_noise();
        let strong = suppress && self.noise_suppression_level == NoiseSuppressionLevel::Strong;
        ProcessingConfig {
            echo_cancellation: self.voice_processing || self.echo_cancellation,
            gain_control: self.voice_processing || self.automatic_gain,
            high_pass_filter: true,
            // Strong replaces libwebrtc's suppression instead of stacking on it.
            noise_suppression: suppress && !strong,
            denoiser: strong,
        }
    }

    /// Whether the strength choice has any effect: while no suppression runs it has none.
    pub fn suppresses_noise(self) -> bool {
        self.voice_processing || self.noise_suppression
    }
}

/// A soundboard clip to play into the call: the decoded audio and its volumes.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipAudio {
    /// Interleaved samples in -1.0..=1.0.
    pub samples: Vec<f32>,
    pub channels: u16,
    pub sample_rate: u32,
    /// The clip's own volume in percent, for everybody.
    pub volume: u8,
    /// How loud we hear it ourselves, in percent of the clip's volume.
    pub local_volume: u8,
}

/// Why the call's microphone does not work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicProblem {
    /// Windows' privacy settings keep desktop apps away from it.
    Blocked,
    /// Diddy was refused the permission.
    Denied,
    /// It is there but does not open, or delivers nothing: another app holds
    /// it, or its driver fails.
    Busy,
    /// No microphone is connected.
    Missing,
    /// The noise filter and echo canceller keep failing; the plain
    /// microphone is sent.
    Processing,
}

/// The system sound of our own screen share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SystemSoundState {
    /// Not sharing, or sharing without it.
    #[default]
    Off,
    /// The others hear what this computer plays, without Diddy itself.
    Sharing,
    /// It should be shared but could not be: why, in English, and the part of
    /// that the interface words itself.
    Failed {
        why: String,
        failure: Option<CallFailure>,
    },
}

/// Why a call ended by itself ([`CallStatus::Ended`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallEndReason {
    /// Nothing more is known.
    Over,
    EverybodyLeft,
    Declined,
    Unanswered,
    /// A room admin closed the call.
    Closed,
    /// The other person could not be rung.
    NotStarted,
    /// The connection to the call server broke and did not come back.
    ConnectionLost,
    /// The call server did not let us in.
    Refused,
    /// The call server was never reached.
    Unreachable,
    /// The homeserver has no call server (no LiveKit token endpoint).
    Unsupported,
}

impl CallEndReason {
    /// Something broke, as opposed to a call that is simply over: the user
    /// may want to join again.
    pub fn is_failure(self) -> bool {
        match self {
            Self::Over | Self::EverybodyLeft | Self::Declined | Self::Unanswered | Self::Closed => {
                false
            }
            Self::NotStarted
            | Self::ConnectionLost
            | Self::Refused
            | Self::Unreachable
            | Self::Unsupported => true,
        }
    }
}

/// Our own call session, rebuilt and re-sent whenever something changes.
#[derive(Clone, Debug)]
pub struct CallSessionView {
    pub room_id: String,
    /// A one-to-one call, which is over as soon as one of the two leaves.
    pub direct: bool,
    pub status: CallStatus,
    /// A local reminder while speaking into a muted microphone.
    pub talking_muted: bool,
    pub muted: bool,
    pub deafened: bool,
    pub camera_on: bool,
    pub screen_sharing: bool,
    /// Whether the share carries the system sound.
    pub system_sound: SystemSoundState,
    /// The members whose screen share we watch; everybody else's is not
    /// received.
    pub watching: HashSet<String>,
    /// Media is end-to-end encrypted with per-participant keys.
    pub encrypted: bool,
    pub participants: Vec<CallParticipant>,
    pub video: Vec<VideoStream>,
    /// A non-fatal problem worth telling the user about (no speakers, ...).
    pub notice: Option<CallNotice>,
    /// Why our microphone does not work.
    pub mic_problem: Option<MicProblem>,
    /// In an encrypted call, how many of the others we cannot hear or see
    /// because their key has not arrived.
    pub missing_keys: usize,
    /// This device is not verified, in an encrypted call that takes keys from
    /// unverified devices: the call works, but people who only accept verified
    /// devices, or who verified us, cannot hear or see us.
    pub unverified_device: bool,
    /// The round trip to the call server, once measured.
    pub ping_ms: Option<u32>,
}

/// A camera, microphone, or speaker and the identifier used to select it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaDevice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioDevices {
    pub inputs: Vec<MediaDevice>,
    pub outputs: Vec<MediaDevice>,
}

/// A window or screen that can be shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareSource {
    pub id: u64,
    pub title: String,
    /// A single window rather than a whole screen.
    pub is_window: bool,
}

/// One device in a room's call, seen without joining it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallMember {
    pub user_id: String,
    /// Not known for every membership, e.g. in unencrypted rooms.
    pub device_id: Option<String>,
}

#[derive(Clone, Debug)]
pub enum CallEvent {
    /// Who is in a room's call right now (Matrix user IDs, one per device);
    /// empty when there is no call.
    RoomCall {
        room_id: String,
        participants: Vec<String>,
    },
    /// Why we may not start or join each of these rooms' calls; `None` once we
    /// may. One event for everything checked together, as the UI redraws for
    /// each.
    RoomCallAccess {
        rooms: Vec<(String, Option<CallBlock>)>,
    },
    /// Our active call, or `None` once it is over.
    Session(Option<CallSessionView>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32) -> VideoFrame {
        VideoFrame::new(width, 1, vec![0; width as usize * 4])
    }

    const TILE: Drawn = Drawn {
        width: 400,
        height: 225,
        fills: false,
    };

    #[test]
    fn frames_are_prepared_once_for_every_request() {
        let slot = FrameSlot::new();
        assert!(!slot.requested());
        assert!(slot.clone().take_latest().is_none());
        assert!(!slot.requested(), "taking a frame asks for none");
        slot.request(TILE);
        assert_eq!(slot.request_waiting().map(|r| r.drawn), Some(TILE));
        slot.publish(frame(1));
        assert!(!slot.requested());
        assert!(slot.take_latest().is_some());
        assert!(!slot.requested());
    }

    #[test]
    fn a_slot_is_looked_at_from_a_request_until_the_viewer_goes() {
        let slot = FrameSlot::new();
        let long = Duration::from_secs(60);
        assert!(!slot.looked_at_within(long));
        slot.request(TILE);
        slot.publish(frame(1));
        assert!(slot.take_latest().is_some());
        assert!(slot.looked_at_within(long), "answered and painted");
        slot.release();
        assert!(!slot.looked_at_within(long));
    }

    #[test]
    fn a_new_frame_is_news_once_unless_it_was_taken_already() {
        let slot = FrameSlot::new();
        assert!(!slot.take_news());
        slot.publish(frame(1));
        assert!(slot.take_news());
        assert!(!slot.take_news(), "nobody took it, and it is not new");
        slot.publish(frame(2));
        assert!(slot.take_latest().is_some());
        assert!(!slot.take_news(), "painted for another reason");
    }

    #[test]
    fn a_released_slot_holds_no_frame_and_waits_for_the_next_request() {
        let slot = FrameSlot::new();
        slot.publish(frame(2));
        slot.request(TILE);
        slot.release();
        assert!(!slot.requested(), "nobody is looking");
        assert!(slot.take_latest().is_none(), "the old frame is gone");
        slot.request(TILE);
        assert_eq!(slot.request_waiting().map(|r| r.viewer), Some(1));
    }

    #[test]
    fn an_answer_leaves_a_newer_request_waiting() {
        let slot = FrameSlot::new();
        slot.request(TILE);
        let first = slot.request_waiting().expect("it waits");
        let larger = Drawn { width: 800, ..TILE };
        slot.request(larger);
        slot.answer(first, frame(1));
        assert!(slot.take_latest().is_some());
        let second = slot.request_waiting().expect("the newer one waits");
        assert_eq!(second.drawn, larger);
        slot.answer(second, frame(2));
        assert!(!slot.requested());
    }

    #[test]
    fn an_answer_for_a_viewer_who_left_is_not_kept() {
        let slot = FrameSlot::new();
        slot.request(TILE);
        let request = slot.request_waiting().expect("it waits");
        slot.release();
        slot.answer(request, frame(1));
        assert!(slot.take_latest().is_none());
    }

    #[test]
    fn the_media_side_hears_of_every_request() {
        let slot = FrameSlot::new();
        // The viewer can be quicker than the task that receives.
        slot.request(TILE);
        let heard = Arc::new(Mutex::new(0));
        let count = heard.clone();
        slot.on_request(move || *count.lock().expect("not poisoned") += 1);
        slot.request(TILE);
        slot.clone().request(TILE);
        assert_eq!(*heard.lock().expect("not poisoned"), 3);
    }

    #[test]
    fn slot_only_yields_new_frames() {
        let slot = FrameSlot::new();
        assert!(slot.take_latest().is_none());
        let original = frame(2);
        let pixels = original.bgra.as_ptr();
        slot.publish(original);
        let first = slot.take_latest().expect("a frame");
        assert_eq!(first.width, 2);
        assert_eq!(first.bgra.as_ptr(), pixels);
        assert!(slot.take_latest().is_none());
        slot.publish(frame(3));
        slot.publish(frame(4));
        let latest = slot.take_latest().expect("a newer frame");
        assert_eq!(latest.width, 4, "older frames are dropped");
        assert!(slot.clone().take_latest().is_none());
    }

    #[test]
    fn clones_share_the_slot() {
        let slot = FrameSlot::new();
        let other = slot.clone();
        assert!(slot.same_as(&other));
        assert!(!slot.same_as(&FrameSlot::new()));
        other.publish(frame(1));
        assert!(slot.take_latest().is_some());
    }

    fn voice(voice_processing: bool, noise_suppression: bool, strong: bool) -> VoiceSettings {
        VoiceSettings {
            voice_processing,
            echo_cancellation: false,
            noise_suppression,
            noise_suppression_level: if strong {
                NoiseSuppressionLevel::Strong
            } else {
                NoiseSuppressionLevel::Standard
            },
            automatic_gain: false,
        }
    }

    #[test]
    fn voice_processing_turns_on_everything_and_the_switches_add_their_part() {
        let all = voice(true, false, false).processing();
        assert!(all.echo_cancellation && all.gain_control && all.noise_suppression);
        assert!(!all.denoiser);

        let defaults = VoiceSettings::default().processing();
        assert!(defaults.echo_cancellation);
        assert!(defaults.noise_suppression && defaults.gain_control);
        assert!(!defaults.denoiser);

        assert_eq!(
            voice(false, false, false).processing(),
            ProcessingConfig {
                echo_cancellation: false,
                gain_control: false,
                high_pass_filter: true,
                noise_suppression: false,
                denoiser: false,
            }
        );
    }

    #[test]
    fn the_echo_switch_alone_turns_on_only_echo_cancellation() {
        let echo = VoiceSettings {
            echo_cancellation: true,
            ..voice(false, false, false)
        }
        .processing();
        assert_eq!(
            echo,
            ProcessingConfig {
                echo_cancellation: true,
                gain_control: false,
                high_pass_filter: true,
                noise_suppression: false,
                denoiser: false,
            }
        );
    }

    #[test]
    fn strong_suppression_replaces_libwebrtcs_instead_of_stacking_on_it() {
        for (voice_processing, switch) in [(false, true), (true, false), (true, true)] {
            let config = voice(voice_processing, switch, true).processing();
            assert!(config.denoiser, "{voice_processing} {switch}");
            assert!(!config.noise_suppression, "{voice_processing} {switch}");
            assert_eq!(config.echo_cancellation, voice_processing);
        }
    }

    #[test]
    fn the_level_does_nothing_while_suppression_is_off() {
        let config = voice(false, false, true).processing();
        assert!(!config.denoiser && !config.noise_suppression);
        assert!(!voice(false, false, true).suppresses_noise());
        assert!(voice(false, true, false).suppresses_noise());
        assert!(voice(true, false, false).suppresses_noise());
    }
}
