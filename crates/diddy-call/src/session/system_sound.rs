//! The system sound of our screen share: a second track, published while we
//! share and the switch for it is on.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use matrix_rtc_call_sdk::LiveKitCall;
use matrix_rtc_transport::{
    AudioFrame, AudioSourceConfig, LocalTrackHandle, MediaStreamKind, PublishOptions,
};
use tokio::task::JoinHandle;

use crate::pcm::SAMPLE_RATE;
use crate::system_audio::{self, BLOCK_FRAMES, CHANNELS, SystemAudioCapture};

pub(super) struct SystemSound {
    track: Arc<dyn LocalTrackHandle>,
    /// Runs as long as the capture does, and ends with why it stopped.
    pub task: JoinHandle<String>,
}

impl SystemSound {
    pub async fn start(call: &LiveKitCall) -> Result<Self> {
        // The capture first: where it cannot run, nothing is published.
        let capture = tokio::task::spawn_blocking(system_audio::start)
            .await
            .context("the sound capture stopped unexpectedly")??;
        let track = call
            .publish(PublishOptions {
                kind: MediaStreamKind::ScreenShareAudio,
                audio: Some(AudioSourceConfig {
                    sample_rate: SAMPLE_RATE,
                    num_channels: CHANNELS as u32,
                }),
                ..PublishOptions::microphone()
            })
            .await
            .context("could not publish the system sound")?;
        let task = tokio::spawn(pump(capture, track.clone()));
        Ok(Self { track, task })
    }

    pub async fn stop(self) {
        self.task.abort();
        // The capture ends with the task, before the track goes.
        let _ = self.task.await;
        unpublish(&self.track).await;
    }

    /// For a task the actor has already joined.
    pub async fn finish(self) {
        unpublish(&self.track).await;
    }
}

async fn pump(capture: Box<dyn SystemAudioCapture>, track: Arc<dyn LocalTrackHandle>) -> String {
    let blocks = capture.blocks();
    while let Ok(data) = blocks.recv().await {
        let frame = AudioFrame {
            data,
            sample_rate: SAMPLE_RATE,
            num_channels: CHANNELS as u32,
            samples_per_channel: BLOCK_FRAMES as u32,
        };
        if let Err(err) = track.capture_audio(frame).await {
            return format!("the sound could not be sent: {err}");
        }
    }
    capture
        .failure()
        .unwrap_or_else(|| "The sound capture stopped.".to_owned())
}

async fn unpublish(track: &Arc<dyn LocalTrackHandle>) {
    if let Err(error) = track.unpublish().await {
        tracing::debug!("unpublishing the system sound failed: {error}");
    }
}
