//! What we receive from others.

use diddy_rtc::media::{AudioFrame, StreamKind};
use futures_util::stream::{BoxStream, Stream, StreamExt as _};
use livekit::track::RemoteTrack as NativeTrack;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::video_frame::BoxVideoFrame;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use tokio::sync::watch;

use super::frames;
use crate::pcm::SAMPLE_RATE;

/// Our speakers get one mix in mono.
const CHANNELS: i32 = 1;

/// A stream that is on its way to us, for as long as it is.
pub struct Received {
    pub identity: String,
    pub kind: StreamKind,
    track: NativeTrack,
    /// Dropped with it, which ends whoever listens.
    here: watch::Sender<()>,
}

impl Received {
    pub fn new(identity: String, kind: StreamKind, track: NativeTrack) -> Self {
        Self {
            identity,
            kind,
            track,
            here: watch::Sender::new(()),
        }
    }

    pub fn track(&self) -> RemoteTrack {
        RemoteTrack {
            track: self.track.clone(),
            here: self.here.subscribe(),
        }
    }
}

/// Somebody else's stream. Asking it for frames starts listening; dropping them stops that.
#[derive(Clone)]
pub struct RemoteTrack {
    track: NativeTrack,
    here: watch::Receiver<()>,
}

impl RemoteTrack {
    /// Ends when the track goes. `None` if it is gone, or carries pictures.
    pub fn audio_frames(&self) -> Option<BoxStream<'static, AudioFrame>> {
        let NativeTrack::Audio(track) = &self.track else {
            return None;
        };
        let here = still_here(&self.here)?;
        let frames = NativeAudioStream::new(track.rtc_track(), SAMPLE_RATE as i32, CHANNELS);
        Some(until_gone(frames.map(frames::audio_from_native), here).boxed())
    }

    /// Ends when the track goes. `None` if it is gone, or carries sound. A slow reader misses
    /// pictures and gets the newest one, as libwebrtc keeps only that. Each one refers to the
    /// decoder's buffer: nothing is copied or converted here.
    pub fn video_frames(&self) -> Option<BoxStream<'static, BoxVideoFrame>> {
        let NativeTrack::Video(track) = &self.track else {
            return None;
        };
        let here = still_here(&self.here)?;
        let pictures = NativeVideoStream::new(track.rtc_track());
        Some(until_gone(pictures, here).boxed())
    }
}

fn still_here(here: &watch::Receiver<()>) -> Option<watch::Receiver<()>> {
    here.has_changed().is_ok().then(|| here.clone())
}

/// libwebrtc's streams go on without frames when their track has ended.
fn until_gone<S: Stream>(frames: S, mut here: watch::Receiver<()>) -> impl Stream<Item = S::Item> {
    frames.take_until(async move { while here.changed().await.is_ok() {} })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::stream;

    use super::*;

    #[tokio::test]
    async fn frames_end_with_their_track() {
        let sender = watch::Sender::new(());
        let here = sender.subscribe();
        let endless = stream::iter([1, 2]).chain(stream::pending());
        let mut frames = Box::pin(until_gone(endless, still_here(&here).unwrap()));
        assert_eq!(frames.next().await, Some(1));
        assert_eq!(frames.next().await, Some(2));
        drop(sender);
        let end = tokio::time::timeout(Duration::from_secs(5), frames.next());
        assert_eq!(end.await, Ok(None));
        assert!(still_here(&here).is_none(), "nobody listens to it again");
    }
}
