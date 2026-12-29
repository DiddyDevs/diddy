use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use diddy_rtc::media::{PublishOptions, StreamKind, VideoFrame};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::{convert, retract};
use crate::camera::{self, CameraInput};
use crate::encoder_demand::{self, EncoderDemand, Send, Watchers};
use crate::failure::CallFailure;
use crate::rtc::livekit::LocalTrack;
use crate::rtc::native::Call;
use crate::video::{FRAME_INTERVAL_MS, picture_size};
use crate::view::FrameSlot;

/// Time between two pictures at the lowest rate a camera is published at.
const CAMERA_FRAME_TIME: Duration = Duration::from_millis(1000 / 15);

/// The camera, being opened while the call connects. Dropped unused (the join failed, or we
/// left), it is closed again.
pub(super) struct Opening(JoinHandle<Result<CameraInput>>);

impl Opening {
    pub fn start(id: Option<String>) -> Self {
        Self(tokio::spawn(async move {
            camera::request_permission().await?;
            CameraInput::open(id.as_deref()).await
        }))
    }

    pub async fn input(mut self) -> Result<CameraInput> {
        (&mut self.0).await.context(CallFailure::CameraStart)?
    }

    pub async fn close(self) {
        if let Ok(input) = self.input().await {
            input.close().await;
        }
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) struct CameraTrack {
    stop: oneshot::Sender<()>,
    pub task: JoinHandle<Result<()>>,
    pub slot: FrameSlot,
}

impl CameraTrack {
    pub async fn start(call: &Call, mut input: CameraInput) -> Result<Self> {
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
        Ok(Self { stop, task, slot })
    }

    pub async fn stop(self, call: Option<&Call>) {
        let _ = self.stop.send(());
        let _ = self.task.await;
        retract(call, StreamKind::Camera).await;
    }

    /// The actor has already joined the capture task in this path.
    pub async fn finish(self, call: Option<&Call>) {
        retract(call, StreamKind::Camera).await;
    }
}

async fn publish(
    call: &Call,
    input: &mut CameraInput,
) -> Result<(Arc<dyn LocalTrack>, VideoFrame)> {
    // Use the converted frame's actual dimensions for the simulcast layers.
    let first = input.next_frame().await?;
    let track = call
        .publish(PublishOptions::video(
            StreamKind::Camera,
            (first.buffer.width, first.buffer.height),
            true,
        ))
        .await
        .context(CallFailure::CameraPublish)?;
    Ok((track, first))
}

async fn pump(
    input: &mut CameraInput,
    mut frame: VideoFrame,
    track: Arc<dyn LocalTrack>,
    preview: FrameSlot,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<()> {
    let interval = Duration::from_millis(FRAME_INTERVAL_MS);
    let mut last_preview = Instant::now() - interval;
    let mut demand = EncoderDemand::default();
    let watchers = Watchers::follow(track.clone());
    let mut last = None;
    let result = loop {
        if let Some(request) = preview.request_waiting()
            && last_preview.elapsed() >= interval
        {
            last_preview = Instant::now();
            let (width, height) = super::remote_video::display_size(&frame);
            let size = picture_size(width, height, request.drawn);
            if let Some(bgra) = convert(&frame, size) {
                preview.publish(bgra);
            }
        }
        match demand.next(watchers.any()) {
            Send::Picture => {
                last = Some(encoder_demand::miniature(&frame));
                if let Err(error) = track.capture_video(frame) {
                    break Err(error).context(CallFailure::CameraSend);
                }
            }
            Send::Miniature => send_miniature(&*track, last.take()).await,
            Send::Nothing => {}
        }
        frame = tokio::select! {
            biased;
            _ = &mut cancelled => break Ok(()),
            frame = input.next_frame() => match frame {
                Ok(frame) => frame,
                Err(error) => break Err(error),
            },
        };
    };
    if demand.stop() == Send::Miniature {
        send_miniature(&*track, last.take()).await;
    }
    result
}

/// Makes the encoder let go of its buffers (see [`encoder_demand`]).
async fn send_miniature(track: &dyn LocalTrack, last: Option<VideoFrame>) {
    if let Some(mut frame) = last {
        let wait = CAMERA_FRAME_TIME + encoder_demand::PAUSE;
        tokio::time::sleep(wait).await;
        frame.timestamp_us += i64::try_from(wait.as_micros()).unwrap_or(0);
        // Fails only once the track is gone, and its encoder with it.
        let _ = track.capture_video(frame);
    }
}
