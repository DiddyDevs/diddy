use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use matrix_rtc_call_sdk::LiveKitCall;
use matrix_rtc_transport::{LocalTrackHandle, PublishOptions, VideoFrame, VideoSourceConfig};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::convert;
use crate::camera::CameraInput;
use crate::share_quality::max_frame_width;
use crate::video::FRAME_INTERVAL_MS;
use crate::view::FrameSlot;
use crate::view::VideoSource;

pub(super) struct CameraTrack {
    track: Arc<dyn LocalTrackHandle>,
    stop: oneshot::Sender<()>,
    pub task: JoinHandle<Result<()>>,
    pub slot: FrameSlot,
}

impl CameraTrack {
    pub async fn start(call: &LiveKitCall, id: Option<&str>) -> Result<Self> {
        let mut input = CameraInput::open(id).await?;
        let (track, first_frame) = match publish(call, &mut input).await {
            Ok(published) => published,
            Err(error) => {
                input.close().await;
                return Err(error);
            }
        };
        let slot = FrameSlot::new();
        let preview = slot.clone();
        let publication = track.clone();
        let (stop, cancelled) = oneshot::channel();
        let task = tokio::spawn(async move {
            let result = pump(&mut input, first_frame, publication, preview, cancelled).await;
            input.close().await;
            result
        });
        Ok(Self {
            track,
            stop,
            task,
            slot,
        })
    }

    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
        unpublish(&self.track).await;
    }

    /// The actor has already joined the capture task in this path.
    pub async fn finish(self) {
        unpublish(&self.track).await;
    }
}

async fn publish(
    call: &LiveKitCall,
    input: &mut CameraInput,
) -> Result<(Arc<dyn LocalTrackHandle>, VideoFrame)> {
    // Use the converted frame's actual dimensions for the simulcast layers.
    let first = input.next_frame().await?;
    let track = call
        .publish(PublishOptions::camera(VideoSourceConfig {
            width: first.buffer.width,
            height: first.buffer.height,
        }))
        .await
        .context("Could not publish camera video")?;
    Ok((track, first))
}

async fn pump(
    input: &mut CameraInput,
    mut frame: VideoFrame,
    track: Arc<dyn LocalTrackHandle>,
    preview: FrameSlot,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<()> {
    let interval = Duration::from_millis(FRAME_INTERVAL_MS);
    let mut last_preview = Instant::now() - interval;
    loop {
        if last_preview.elapsed() >= interval {
            last_preview = Instant::now();
            if let Some(bgra) = convert(&frame.buffer, max_frame_width(VideoSource::Camera)) {
                preview.publish(bgra);
            }
        }
        track
            .capture_video(frame)
            .context("Could not send camera video")?;
        frame = tokio::select! {
            biased;
            _ = &mut cancelled => return Ok(()),
            frame = input.next_frame() => frame?,
        };
    }
}

async fn unpublish(track: &Arc<dyn LocalTrackHandle>) {
    if let Err(error) = track.unpublish().await {
        tracing::debug!("unpublishing the camera failed: {error}");
    }
}
