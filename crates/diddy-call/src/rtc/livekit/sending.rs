//! What we send.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use diddy_rtc::media::{AudioFrame, PublishOptions, SendLayer, StreamKind, VideoFrame};
use diddy_rtc::port::LinkId;
use futures_util::future::BoxFuture;
use livekit::Room;
use livekit::prelude::{LocalAudioTrack, LocalTrackPublication, LocalVideoTrack, RtcAudioSource};
use livekit::track::LocalTrack as NativeTrack;
use livekit::webrtc::audio_source::AudioSourceOptions;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tracing::{debug, warn};

use super::link::Link;
use super::sending_key::KeyGate;
use super::{Call, frames, lock, rules};
use crate::pcm::SAMPLE_RATE;

/// How much sound a track takes ahead of sending it. Whoever gives it more waits. The soundboard
/// counts on this much (`soundboard::TrackQueue`).
const QUEUE_MS: u32 = 1_000;

/// A stream of ours that is published. Dropping it does not end it, [`super::LiveKit::unpublish`]
/// does.
pub trait LocalTrack: Send + Sync {
    /// Waits while more than a second of sound is still to be sent.
    fn capture_audio(&self, frame: AudioFrame) -> BoxFuture<'_, Result<(), TrackError>>;

    /// Callable from any thread.
    fn capture_video(&self, frame: VideoFrame) -> Result<(), TrackError>;

    fn set_muted(&self, muted: bool);

    /// Each size the pictures are encoded in, and whether the server wants it. `None` if that is
    /// not known, empty before anything was sent.
    fn send_layers(&self) -> BoxFuture<'_, Option<Vec<SendLayer>>>;
}

/// Why a track did not take a frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackError {
    /// It is not published any more, or its connection is gone.
    Gone,
    /// Not a frame for this track.
    Rejected(String),
}

impl fmt::Display for TrackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => f.write_str("the track is no longer published"),
            Self::Rejected(why) => write!(f, "the frame does not fit the track: {why}"),
        }
    }
}

impl std::error::Error for TrackError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishError {
    /// There is no such connection, or it is not up yet.
    NotConnected,
    /// Pictures without a size.
    NoSize,
    /// Unpublished again, published anew or disconnected before it was done.
    Gone,
    Failed(String),
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => f.write_str("not connected to the media server"),
            Self::NoSize => f.write_str("the pictures have no size"),
            Self::Gone => f.write_str("no longer wanted"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for PublishError {}

enum Source {
    Audio(NativeAudioSource),
    Video(NativeVideoSource),
}

/// A track of ours at one media server.
pub(super) struct Sent {
    link: Arc<Link>,
    room: Arc<Room>,
    track: NativeTrack,
    source: Source,
    gate: Mutex<KeyGate>,
    gone: AtomicBool,
    runtime: Handle,
}

impl Sent {
    fn new(link: Arc<Link>, room: Arc<Room>, options: &PublishOptions) -> Self {
        let name = match options.kind {
            StreamKind::Microphone => "microphone",
            StreamKind::Camera => "camera",
            StreamKind::ScreenShare => "screen_share",
            StreamKind::ScreenShareAudio => "screen_share_audio",
        };
        let (source, track) = if options.kind.is_video() {
            let (width, height) = options.size;
            // Sends black pictures until it gets the first one, so that the server does not give
            // up on the track while somebody still picks a screen.
            let source = NativeVideoSource::new(
                VideoResolution { width, height },
                options.kind == StreamKind::ScreenShare,
            );
            let track =
                LocalVideoTrack::create_video_track(name, RtcVideoSource::Native(source.clone()));
            (Source::Video(source), NativeTrack::Video(track))
        } else {
            // What we capture is processed already, see `audio`.
            let source = NativeAudioSource::new(
                AudioSourceOptions {
                    echo_cancellation: false,
                    noise_suppression: false,
                    auto_gain_control: false,
                },
                SAMPLE_RATE,
                rules::channels(options.kind),
                QUEUE_MS,
            );
            let track =
                LocalAudioTrack::create_audio_track(name, RtcAudioSource::Native(source.clone()));
            (Source::Audio(source), NativeTrack::Audio(track))
        };
        Self {
            link,
            room,
            track,
            source,
            gate: Mutex::default(),
            gone: AtomicBool::new(false),
            runtime: Handle::current(),
        }
    }

    /// Whether to pass on a frame or to drop it: see [`super::sending_key`].
    fn takes_frames(&self) -> Result<bool, TrackError> {
        if self.gone.load(Ordering::Acquire) {
            return Err(TrackError::Gone);
        }
        Ok(!self.link.encrypted || lock(&self.gate).is_open(self.track.sid().as_str()))
    }

    pub(super) fn end(&self) {
        self.gone.store(true, Ordering::Release);
    }

    async fn unpublish(&self) {
        self.end();
        let sid = self.track.sid();
        if let Err(error) = self.room.local_participant().unpublish_track(&sid).await {
            debug!("unpublishing {sid} failed: {error}");
        }
    }
}

impl LocalTrack for Sent {
    fn capture_audio(&self, frame: AudioFrame) -> BoxFuture<'_, Result<(), TrackError>> {
        Box::pin(async move {
            let Source::Audio(source) = &self.source else {
                return Err(TrackError::Rejected("sound for a video track".into()));
            };
            if !self.takes_frames()? {
                return Ok(());
            }
            source
                .capture_frame(&frames::audio_to_native(frame))
                .await
                .map_err(|error| TrackError::Rejected(error.message))
        })
    }

    fn capture_video(&self, frame: VideoFrame) -> Result<(), TrackError> {
        let Source::Video(source) = &self.source else {
            return Err(TrackError::Rejected("a picture for an audio track".into()));
        };
        if !self.takes_frames()? {
            return Ok(());
        }
        let frame = frames::to_native(&frame)
            .ok_or_else(|| TrackError::Rejected("not a whole picture".into()))?;
        // That it is dropped to keep to the frame rate is not an error.
        source.capture_frame(&frame);
        Ok(())
    }

    fn set_muted(&self, muted: bool) {
        // LiveKit tells the server on a task.
        let _runtime = self.runtime.enter();
        match (&self.track, muted) {
            (NativeTrack::Audio(track), true) => track.mute(),
            (NativeTrack::Audio(track), false) => track.unmute(),
            (NativeTrack::Video(track), true) => track.mute(),
            (NativeTrack::Video(track), false) => track.unmute(),
        }
    }

    fn send_layers(&self) -> BoxFuture<'_, Option<Vec<SendLayer>>> {
        Box::pin(async move {
            let stats = self.track.get_stats().await.ok()?;
            Some(rules::layers(&stats))
        })
    }
}

impl Call {
    /// On a task of its own, so that a caller who gives up leaves nothing half published.
    pub(super) async fn publish(
        self: &Arc<Self>,
        id: LinkId,
        options: &PublishOptions,
    ) -> Result<Arc<Sent>, PublishError> {
        let (call, options) = (self.clone(), options.clone());
        let (reply, answer) = oneshot::channel();
        self.runtime.spawn(async move {
            let published = call.publish_here(id, &options).await;
            if let Err(Ok(sent)) = reply.send(published) {
                call.forget_track(options.kind, &sent);
                sent.unpublish().await;
            }
        });
        answer.await.unwrap_or(Err(PublishError::Gone))
    }

    async fn publish_here(
        &self,
        id: LinkId,
        options: &PublishOptions,
    ) -> Result<Arc<Sent>, PublishError> {
        let link = self.link(id).ok_or(PublishError::NotConnected)?;
        let room = link.room().ok_or(PublishError::NotConnected)?;
        let track_options = rules::track_options(options).ok_or(PublishError::NoSize)?;
        let sent = Arc::new(Sent::new(link, room.clone(), options));
        // Known before it is published: LiveKit may tell us of it before it tells our caller.
        let old = lock(&self.tracks).insert(options.kind, sent.clone());
        if let Some(old) = old {
            old.unpublish().await;
        }
        let published = room
            .local_participant()
            .publish_track(sent.track.clone(), track_options)
            .await;
        if let Err(error) = published {
            self.forget_track(options.kind, &sent);
            sent.end();
            return Err(PublishError::Failed(rules::short(&error.to_string())));
        }
        self.set_key_of(&sent);
        let wanted = lock(&self.tracks)
            .get(&options.kind)
            .is_some_and(|current| Arc::ptr_eq(current, &sent));
        if !wanted {
            sent.unpublish().await;
            return Err(PublishError::Gone);
        }
        Ok(sent)
    }

    pub(super) async fn unpublish(&self, kind: StreamKind) {
        let sent = lock(&self.tracks).remove(&kind);
        if let Some(sent) = sent {
            sent.unpublish().await;
        }
    }

    /// Unless another one took its place.
    fn forget_track(&self, kind: StreamKind, sent: &Arc<Sent>) {
        let mut tracks = lock(&self.tracks);
        if tracks.get(&kind).is_some_and(|it| Arc::ptr_eq(it, sent)) {
            tracks.remove(&kind);
        }
    }

    /// LiveKit has published a track, for us or again after a lost connection.
    pub(super) async fn published(
        &self,
        room: &Room,
        track: &NativeTrack,
        publication: &LocalTrackPublication,
    ) {
        let id = native_id(track);
        let sent = lock(&self.tracks)
            .values()
            .find(|sent| native_id(&sent.track) == id)
            .cloned();
        match sent {
            Some(sent) => {
                self.set_key_of(&sent);
                // LiveKit switches on whatever it publishes again.
                match &sent.track {
                    NativeTrack::Audio(track) if track.is_muted() => track.disable(),
                    NativeTrack::Video(track) if track.is_muted() => track.disable(),
                    _ => {}
                }
            }
            // It was unpublished in the meantime.
            None => {
                let _ = room
                    .local_participant()
                    .unpublish_track(&publication.sid())
                    .await;
            }
        }
    }

    pub(super) fn use_key(&self, identity: &str, index: u8) {
        lock(&self.sending).choose(identity, index);
        let tracks: Vec<_> = lock(&self.tracks).values().cloned().collect();
        for sent in tracks {
            self.set_key_of(&sent);
        }
    }

    /// Has a track encrypt with the current key, and lets frames through from then on.
    fn set_key_of(&self, sent: &Sent) {
        if !sent.link.encrypted {
            return;
        }
        let track = sent.track.sid();
        let of = (sent.room.local_participant().identity(), track);
        // Held until the end, so that nobody sets an older key after a newer one.
        let keys = lock(&self.sending);
        let cryptors = sent.room.e2ee_manager().frame_cryptors();
        // Not there while LiveKit is publishing the track. It tells us once it is.
        if let Some(cryptor) = cryptors.get(&of) {
            cryptor.set_key_index(i32::from(keys.index(of.0.as_str())));
            lock(&sent.gate).keyed(of.1.as_str());
        }
    }

    /// Ends the tracks of a connection that goes.
    pub(super) fn end_tracks(&self, link: &Arc<Link>) {
        lock(&self.tracks).retain(|_, sent| {
            let stays = !Arc::ptr_eq(&sent.link, link);
            if !stays {
                sent.end();
            }
            stays
        });
    }

    pub(super) fn warn_unencrypted(&self, what: impl fmt::Debug) {
        // Such frames are dropped, not sent in the clear.
        warn!("our own media cannot be encrypted: {what:?}");
    }
}

/// Stays the same however often the track is published.
fn native_id(track: &NativeTrack) -> String {
    match track {
        NativeTrack::Audio(track) => track.rtc_track().id(),
        NativeTrack::Video(track) => track.rtc_track().id(),
    }
}
