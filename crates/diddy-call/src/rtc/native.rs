//! A call with LiveKit's native client, as the rest of Diddy uses it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use diddy_rtc::media::{
    AudioFrame, Demand, PublishOptions, SendLayer, StreamKind, VideoFrame,
};
use diddy_rtc::port::{LinkEvent, LinkId, MediaKey, Token};
use diddy_rtc::session::Config;
use diddy_rtc::view::{CallStatus, Participant, Stream};
use futures_util::future::BoxFuture;
use matrix_sdk::Room;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::warn;

use super::call::{self, JoinError, Media, View};
use super::livekit::{LiveKit, LocalTrack, PublishError, RemoteTrack, TrackError};
use super::matrix::KeyTrust;

/// How long to wait before publishing again on a connection that did not take it.
const TRY_AGAIN: Duration = Duration::from_secs(2);

impl Media for LiveKit {
    fn connect(&self, link: LinkId, token: Token, encrypted: bool) {
        Self::connect(self, link, token, encrypted);
    }

    fn disconnect(&self, link: LinkId) {
        Self::disconnect(self, link);
    }

    fn set_key(&self, identity: &str, index: u8, key: &MediaKey) {
        Self::set_key(self, identity, index, key);
    }

    fn use_key(&self, identity: &str, index: u8) {
        Self::use_key(self, identity, index);
    }

    fn set_demand(&self, identity: &str, kind: StreamKind, demand: Demand) {
        Self::set_demand(self, identity, kind, demand);
    }
}

/// A call that we are in.
pub struct Call {
    call: call::Call<LiveKit>,
    published: Arc<Mutex<BTreeMap<StreamKind, Arc<Published>>>>,
    /// Follows our connection: what we send goes on where we are connected next.
    mover: JoinHandle<()>,
}

/// A stream of ours, over all connections that it goes through.
struct Published {
    options: PublishOptions,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    track: Option<(LinkId, Arc<dyn LocalTrack>)>,
    muted: bool,
    ended: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Call {
    /// See [`call::Call::join`].
    pub async fn join(room: &Room, trust: KeyTrust, config: Config) -> Result<Self, JoinError> {
        let (sender, link_events) = async_channel::unbounded::<(LinkId, LinkEvent)>();
        let media = Arc::new(LiveKit::new(sender));
        let call = call::Call::join(room, trust, media.clone(), link_events, config).await?;
        let published = Arc::default();
        let mover = tokio::spawn(move_along(
            media,
            Arc::clone(&published),
            call.views(),
        ));
        Ok(Self {
            call,
            published,
            mover,
        })
    }

    /// Publishes a stream, instead of the one of the same kind that there may be. It goes on by
    /// itself when the connection is lost and made anew.
    pub async fn publish(
        &self,
        options: PublishOptions,
    ) -> Result<Arc<dyn LocalTrack>, PublishError> {
        let link = self.call.view().publish_on.ok_or(PublishError::NotConnected)?;
        let track = self.call.media.publish(link, &options).await?;
        let kind = options.kind;
        let published = Arc::new(Published {
            options,
            now: Mutex::new(Now {
                track: Some((link, track)),
                ..Now::default()
            }),
        });
        if let Some(old) = lock(&self.published).insert(kind, published.clone()) {
            old.end();
        }
        Ok(published)
    }

    pub async fn unpublish(&self, kind: StreamKind) {
        let old = lock(&self.published).remove(&kind);
        if let Some(old) = old {
            old.end();
            self.call.media.unpublish(kind).await;
        }
    }

    pub fn remote_track(&self, member_id: &str, kind: StreamKind) -> Option<RemoteTrack> {
        let view = self.call.view();
        let identities = view.identities.get(member_id)?;
        identities
            .iter()
            .find_map(|identity| self.call.media.remote_track(identity, kind))
    }

    /// Everybody in the call with what they send, we first.
    pub fn participants(&self) -> Vec<Participant> {
        let mut all = self.call.view().participants.clone();
        if let Some(ours) = all.iter_mut().find(|it| it.is_local) {
            let published = lock(&self.published);
            ours.streams = published
                .iter()
                .map(|(kind, published)| Stream {
                    kind: *kind,
                    muted: lock(&published.now).muted,
                })
                .collect();
        }
        all
    }

    pub fn status(&self) -> CallStatus {
        self.call.view().status.clone()
    }

    /// The ping to our media server in milliseconds.
    pub fn round_trip(&self) -> impl Future<Output = Option<u32>> + Send + 'static {
        let (media, link) = (self.call.media.clone(), self.call.view().publish_on);
        async move { media.round_trip(link?).await }
    }

    /// Closes the connections at once, and waits until we are out of the room's call.
    pub async fn leave(&self) {
        self.mover.abort();
        self.call.leave().await;
        self.call.media.close().await;
    }
}

impl std::ops::Deref for Call {
    type Target = call::Call<LiveKit>;

    fn deref(&self) -> &Self::Target {
        &self.call
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.mover.abort();
    }
}

impl Published {
    fn track(&self) -> Result<Option<Arc<dyn LocalTrack>>, TrackError> {
        let now = lock(&self.now);
        if now.ended {
            return Err(TrackError::Gone);
        }
        Ok(now.track.as_ref().map(|(_, track)| track.clone()))
    }

    fn end(&self) {
        let mut now = lock(&self.now);
        now.ended = true;
        now.track = None;
    }

    /// Between two connections what is captured is dropped, and nobody has to stop for that.
    fn passed_over(result: Result<(), TrackError>) -> Result<(), TrackError> {
        match result {
            Err(TrackError::Gone) => Ok(()),
            other => other,
        }
    }
}

impl LocalTrack for Published {
    fn capture_audio(&self, frame: AudioFrame) -> BoxFuture<'_, Result<(), TrackError>> {
        Box::pin(async move {
            match self.track()? {
                Some(track) => Self::passed_over(track.capture_audio(frame).await),
                None => Ok(()),
            }
        })
    }

    fn capture_video(&self, frame: VideoFrame) -> Result<(), TrackError> {
        match self.track()? {
            Some(track) => Self::passed_over(track.capture_video(frame)),
            None => Ok(()),
        }
    }

    fn set_muted(&self, muted: bool) {
        let track = {
            let mut now = lock(&self.now);
            now.muted = muted;
            now.track.as_ref().map(|(_, track)| track.clone())
        };
        if let Some(track) = track {
            track.set_muted(muted);
        }
    }

    fn send_layers(&self) -> BoxFuture<'_, Option<Vec<SendLayer>>> {
        Box::pin(async move { self.track().ok()??.send_layers().await })
    }
}

/// Publishes our streams again on each new connection.
async fn move_along(
    media: Arc<LiveKit>,
    published: Arc<Mutex<BTreeMap<StreamKind, Arc<Published>>>>,
    mut views: watch::Receiver<Arc<View>>,
) {
    loop {
        let link = views.borrow_and_update().publish_on;
        let mut failed = false;
        if let Some(link) = link {
            let ours: Vec<_> = lock(&published).values().cloned().collect();
            for stream in ours {
                let there = lock(&stream.now).track.as_ref().map(|(link, _)| *link);
                if there == Some(link) {
                    continue;
                }
                failed |= !move_to(&media, link, &stream).await;
            }
        }
        tokio::select! {
            changed = views.changed() => if changed.is_err() {
                return;
            },
            () = tokio::time::sleep(TRY_AGAIN), if failed => {}
        }
    }
}

async fn move_to(media: &LiveKit, link: LinkId, stream: &Published) -> bool {
    let track = match media.publish(link, &stream.options).await {
        Ok(track) => track,
        Err(error) => {
            warn!("publishing {:?} again failed: {error}", stream.options.kind);
            return false;
        }
    };
    let ended = {
        let mut now = lock(&stream.now);
        if !now.ended {
            track.set_muted(now.muted);
            now.track = Some((link, track));
        }
        now.ended
    };
    if ended {
        media.unpublish(stream.options.kind).await;
    }
    true
}
