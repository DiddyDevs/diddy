//! What we send in a call, over all the connections that it goes through.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use diddy_rtc::media::{AudioFrame, PublishOptions, SendLayer, StreamKind, VideoFrame};
use diddy_rtc::port::LinkId;
use futures_util::future::BoxFuture;
use tracing::warn;

use super::livekit::{LiveKit, LocalTrack, PublishError, TrackError};

const KINDS: [StreamKind; 4] = [
    StreamKind::Microphone,
    StreamKind::Camera,
    StreamKind::ScreenShare,
    StreamKind::ScreenShareAudio,
];

/// Where streams are published. It has one of each kind: another one takes its place.
pub(super) trait Publisher: Send + Sync {
    fn publish(
        &self,
        link: LinkId,
        options: &PublishOptions,
    ) -> impl Future<Output = Result<Arc<dyn LocalTrack>, PublishError>> + Send;

    fn unpublish(&self, kind: StreamKind) -> impl Future<Output = ()> + Send;
}

impl Publisher for LiveKit {
    async fn publish(
        &self,
        link: LinkId,
        options: &PublishOptions,
    ) -> Result<Arc<dyn LocalTrack>, PublishError> {
        Self::publish(self, link, options).await
    }

    async fn unpublish(&self, kind: StreamKind) {
        Self::unpublish(self, kind).await;
    }
}

/// Our streams, by kind.
#[derive(Default)]
pub(super) struct Streams {
    published: Mutex<BTreeMap<StreamKind, Arc<Published>>>,
    /// One for each kind, held while a stream of it is published or taken down. Without that, a
    /// stream moving to another connection takes the place of the one that has just replaced it.
    turns: [tokio::sync::Mutex<()>; KINDS.len()],
}

/// A stream of ours.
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

impl Streams {
    async fn turn(&self, kind: StreamKind) -> tokio::sync::MutexGuard<'_, ()> {
        self.turns[kind as usize].lock().await
    }

    /// Each kind that we send, and whether it is muted.
    pub fn muted(&self) -> Vec<(StreamKind, bool)> {
        lock(&self.published)
            .iter()
            .map(|(kind, stream)| (*kind, lock(&stream.now).muted))
            .collect()
    }

    /// Publishes a stream, instead of the one of the same kind that there may be. `link` says
    /// where our streams belong by now.
    pub async fn publish(
        &self,
        media: &impl Publisher,
        link: impl Fn() -> Option<LinkId>,
        options: PublishOptions,
    ) -> Result<Arc<dyn LocalTrack>, PublishError> {
        let kind = options.kind;
        let _turn = self.turn(options.kind).await;
        let link = link().ok_or(PublishError::NotConnected)?;
        let track = media.publish(link, &options).await?;
        let stream = Arc::new(Published {
            options,
            now: Mutex::new(Now {
                track: Some((link, track)),
                ..Now::default()
            }),
        });
        if let Some(old) = lock(&self.published).insert(kind, stream.clone()) {
            old.end();
        }
        Ok(stream)
    }

    pub async fn unpublish(&self, media: &impl Publisher, kind: StreamKind) {
        let _turn = self.turn(kind).await;
        let Some(old) = lock(&self.published).remove(&kind) else {
            return;
        };
        old.end();
        media.unpublish(kind).await;
    }

    /// Publishes again what is not on the connection it belongs on. `false` if some of it failed.
    pub async fn move_all(
        &self,
        media: &impl Publisher,
        link: impl Fn() -> Option<LinkId>,
    ) -> bool {
        let mut moved = true;
        for kind in KINDS {
            moved &= self.move_one(media, &link, kind).await;
        }
        moved
    }

    async fn move_one(
        &self,
        media: &impl Publisher,
        link: impl Fn() -> Option<LinkId>,
        kind: StreamKind,
    ) -> bool {
        let _turn = self.turn(kind).await;
        // Only now: it may have been replaced or have ended until it was our turn.
        let stream = lock(&self.published).get(&kind).cloned();
        let (Some(stream), Some(link)) = (stream, link()) else {
            return true;
        };
        if lock(&stream.now)
            .track
            .as_ref()
            .is_some_and(|(there, _)| *there == link)
        {
            return true;
        }
        let track = match media.publish(link, &stream.options).await {
            Ok(track) => track,
            Err(error) => {
                warn!("publishing {kind:?} again failed: {error}");
                return false;
            }
        };
        let mut now = lock(&stream.now);
        track.set_muted(now.muted);
        now.track = Some((link, track));
        true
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

#[cfg(test)]
mod spec;
