//! The system sound of our screen share: a second track, published while we
//! share and the switch for it is on.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use diddy_rtc::media::{AudioFrame, PublishOptions, StreamKind};
use tokio::task::JoinHandle;

use super::retract;
use crate::CallFailure;
use crate::pcm::SAMPLE_RATE;
use crate::rtc::livekit::LocalTrack;
use crate::rtc::native::Call;
use crate::system_audio::{self, BLOCK_FRAMES, CHANNELS, SystemAudioCapture};

pub(super) struct SystemSound {
    /// Runs as long as the capture does, and ends with why it stopped.
    pub task: JoinHandle<(String, Option<CallFailure>)>,
}

impl SystemSound {
    /// `from_phone`: what a phone's screen recording brings along. Otherwise the system's sound.
    pub async fn start(
        call: &Call,
        from_phone: Option<async_channel::Receiver<Vec<i16>>>,
    ) -> Result<Self> {
        // The capture first: where it cannot run, nothing is published.
        let capture: Box<dyn SystemAudioCapture> = match from_phone {
            Some(blocks) => Box::new(PhoneSound(blocks)),
            None => tokio::task::spawn_blocking(system_audio::start)
                .await
                .context("the sound capture stopped unexpectedly")??,
        };
        let track = call
            .publish(PublishOptions::audio(StreamKind::ScreenShareAudio))
            .await
            .context("could not publish the system sound")?;
        let task = tokio::spawn(pump(capture, track));
        Ok(Self { task })
    }

    pub async fn stop(self, call: Option<&Call>) {
        self.task.abort();
        // The capture ends with the task, before the track goes.
        let _ = self.task.await;
        retract(call, StreamKind::ScreenShareAudio).await;
    }

    /// For a task the actor has already joined.
    pub async fn finish(self, call: Option<&Call>) {
        retract(call, StreamKind::ScreenShareAudio).await;
    }
}

/// The sound of the other apps on a phone, see `broadcast`.
struct PhoneSound(async_channel::Receiver<Vec<i16>>);

impl SystemAudioCapture for PhoneSound {
    fn blocks(&self) -> async_channel::Receiver<Vec<i16>> {
        self.0.clone()
    }

    fn failure(&self) -> Option<String> {
        None
    }
}

/// Runs until the capture ends; why it did, with the failure the interface
/// words if it is one.
async fn pump(
    capture: Box<dyn SystemAudioCapture>,
    track: Arc<dyn LocalTrack>,
) -> (String, Option<CallFailure>) {
    let blocks = capture.blocks();
    while let Ok(data) = blocks.recv().await {
        let frame = AudioFrame {
            data,
            sample_rate: SAMPLE_RATE,
            num_channels: CHANNELS as u32,
            samples_per_channel: BLOCK_FRAMES as u32,
        };
        if let Err(err) = track.capture_audio(frame).await {
            return (format!("the sound could not be sent: {err}"), None);
        }
    }
    match capture.failure() {
        Some(reason) => (reason, None),
        None => {
            let stopped = CallFailure::SystemSoundStopped;
            (stopped.to_string(), Some(stopped))
        }
    }
}
