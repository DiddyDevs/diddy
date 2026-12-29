use std::sync::Arc;
use std::time::Instant;

use diddy_rtc::media::{I420Buffer, VideoFrame, VideoRotation};
use futures_util::{Stream, StreamExt as _};
use tokio::sync::{Notify, watch};

use crate::video::{self, I420};
use crate::video_demand::{VideoDemand, Wanted};
use crate::view::{self, FrameSlot, VideoSource};

/// A video of somebody else that we receive.
pub(super) struct RemoteVideo {
    pub user_id: String,
    pub slot: FrameSlot,
    wanted: watch::Receiver<Wanted>,
    /// What we last asked the call server for.
    asked: Option<Wanted>,
}

impl RemoteVideo {
    /// `frames` go into the slot, from [`receive_video`] on a task of its own.
    pub fn new(user_id: String) -> (Self, watch::Sender<Wanted>) {
        let (sender, wanted) = watch::channel(Wanted::Paused);
        let video = Self {
            user_id,
            slot: FrameSlot::new(),
            wanted,
            asked: None,
        };
        (video, sender)
    }

    /// What to ask the call server for, if that is not what it was last asked.
    pub fn changed(&mut self) -> Option<Wanted> {
        let wanted = *self.wanted.borrow();
        (self.asked.replace(wanted) != Some(wanted)).then_some(wanted)
    }
}

/// Feeds a remote video track into the slot the UI asks for frames, and says in
/// `wanted` what of it is needed. `changed` hears when that changes.
///
/// `open` listens to the track, which happens only while somebody looks. The SDK
/// disables the track of a paused video; with a listener on it, libwebrtc would
/// make a black picture of the video's full size for it and keep that for as
/// long as the track, which outlives the call.
pub(crate) async fn receive_video<S: Stream<Item = VideoFrame> + Unpin>(
    open: impl Fn() -> Option<S>,
    slot: FrameSlot,
    source: VideoSource,
    wanted: watch::Sender<Wanted>,
    changed: Arc<Notify>,
) {
    let asked = Arc::new(Notify::new());
    let on_request = asked.clone();
    slot.on_request(move || on_request.notify_one());
    let mut demand = VideoDemand::new(source);
    let mut frames: Option<S> = None;
    let mut newest: Option<VideoFrame> = None;
    let mut again_at: Option<Instant> = None;
    loop {
        tokio::select! {
            frame = async {
                match frames.as_mut() {
                    Some(frames) => frames.next().await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(frame) = frame else { return };
                demand.arrived(display_size(&frame));
                newest = Some(frame);
            }
            () = asked.notified() => {}
            () = async {
                match again_at {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
        let request = slot.request_waiting();
        // Tokio's clock, which the timer below runs on: a test can move it.
        let step = demand.step(request, tokio::time::Instant::now().into_std());
        if let (Some(size), Some(request)) = (step.convert, request)
            && let Some(picture) = newest.as_ref().and_then(|frame| convert(frame, size))
        {
            slot.answer(request, picture);
        }
        if !step.keep {
            newest = None;
        }
        again_at = step.again_at;
        // Before the pause is asked for, see above.
        if step.wanted == Wanted::Paused {
            frames = None;
        } else if frames.is_none() {
            frames = open();
            if frames.is_none() {
                return;
            }
        }
        let is_new = |old: &mut Wanted| std::mem::replace(old, step.wanted) != step.wanted;
        if wanted.send_if_modified(is_new) {
            changed.notify_one();
        }
    }
}

fn oriented((w, h): (u32, u32), rotation: VideoRotation) -> (u32, u32) {
    match rotation {
        VideoRotation::Deg90 | VideoRotation::Deg270 => (h, w),
        _ => (w, h),
    }
}

pub(super) fn display_size(frame: &VideoFrame) -> (u32, u32) {
    oriented((frame.buffer.width, frame.buffer.height), frame.rotation)
}

pub(super) fn convert(frame: &VideoFrame, size: (u32, u32)) -> Option<view::VideoFrame> {
    let buffer: &I420Buffer = &frame.buffer;
    let picture = video::i420_to_bgra(
        &I420 {
            width: buffer.width,
            height: buffer.height,
            y: &buffer.data_y,
            u: &buffer.data_u,
            v: &buffer.data_v,
            stride_y: buffer.stride_y,
            stride_u: buffer.stride_u,
            stride_v: buffer.stride_v,
        },
        oriented(size, frame.rotation),
    )?;
    if frame.rotation == VideoRotation::Deg0 {
        return Some(picture);
    }
    // Turn only the pixels that will be displayed, after downscaling.
    let (width, height) = oriented((picture.width, picture.height), frame.rotation);
    let mut bgra = vec![0; picture.bgra.len()];
    let (w, h) = (picture.width as usize, picture.height as usize);
    for (i, pixel) in picture.bgra.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        let dest = match frame.rotation {
            VideoRotation::Deg90 => x * h + (h - 1 - y),
            VideoRotation::Deg180 => w * h - 1 - i,
            VideoRotation::Deg270 => (w - 1 - x) * h + y,
            VideoRotation::Deg0 => unreachable!(),
        };
        bgra[dest * 4..dest * 4 + 4].copy_from_slice(pixel);
    }
    Some(view::VideoFrame {
        width,
        height,
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::view::Drawn;

    fn frame(width: u32, height: u32) -> VideoFrame {
        let chroma = (width.div_ceil(2) * height.div_ceil(2)) as usize;
        VideoFrame {
            buffer: I420Buffer {
                width,
                height,
                data_y: vec![128; (width * height) as usize],
                stride_y: width,
                data_u: vec![128; chroma],
                stride_u: width.div_ceil(2),
                data_v: vec![128; chroma],
                stride_v: width.div_ceil(2),
            },
            rotation: VideoRotation::Deg0,
            timestamp_us: 0,
        }
    }

    #[tokio::test]
    async fn received_rotation_turns_the_picture_clockwise() {
        let (video, wanted) = RemoteVideo::new("@mia:x".into());
        video.slot.request(drawn(8, 8));
        let (sender, frames) = async_channel::unbounded();
        let mut incoming = frame(4, 2);
        incoming.rotation = VideoRotation::Deg90;
        incoming.buffer.data_y[0] = 235;
        sender.send(incoming).await.unwrap();
        let task = tokio::spawn(receive_video(
            move || Some(Box::pin(frames.clone())),
            video.slot.clone(),
            VideoSource::Camera,
            wanted,
            Arc::new(Notify::new()),
        ));
        let image = soon("rotated picture", picture(&video.slot)).await;
        assert_eq!((image.width, image.height), (2, 4));
        assert!(image.bgra[4] > image.bgra[0]);
        task.abort();
    }

    fn drawn(width: u32, height: u32) -> Drawn {
        Drawn {
            width,
            height,
            fills: false,
        }
    }

    /// Fails instead of waiting for ever, which would keep the whole run up.
    async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), future)
            .await
            .unwrap_or_else(|_| panic!("{what} takes too long"))
    }

    async fn picture(slot: &FrameSlot) -> view::VideoFrame {
        loop {
            if let Some(frame) = slot.take_latest() {
                return frame;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn a_share_that_stands_still_is_there_in_every_size_asked_for() {
        let (mut video, wanted) = RemoteVideo::new("@mia:x".into());
        let changed = Arc::new(Notify::new());
        let (sender, frames) = async_channel::unbounded();
        let task = tokio::spawn(receive_video(
            move || Some(Box::pin(frames.clone())),
            video.slot.clone(),
            VideoSource::ScreenShare,
            wanted,
            changed.clone(),
        ));
        assert_eq!(video.changed(), Some(Wanted::Paused), "it starts paused");
        video.slot.request(drawn(8, 8));
        soon("the request", changed.notified()).await;
        assert_eq!(video.changed(), Some(Wanted::Whole));
        assert_eq!(video.changed(), None);

        sender.send(frame(32, 16)).await.expect("the task runs");
        let small = soon("the first picture", picture(&video.slot)).await;
        assert_eq!((small.width, small.height), (8, 4));
        // No other frame comes, and there is a larger one all the same.
        video.slot.request(drawn(64, 64));
        let whole = soon("the larger picture", picture(&video.slot)).await;
        assert_eq!((whole.width, whole.height), (32, 16));

        drop(sender);
        soon("the end", task)
            .await
            .expect("it ends with the stream");
    }

    #[tokio::test]
    async fn a_request_from_before_the_task_runs_is_heard() {
        let (mut video, wanted) = RemoteVideo::new("@mia:x".into());
        video.slot.request(drawn(8, 8));
        let changed = Arc::new(Notify::new());
        let task = tokio::spawn(receive_video(
            || Some(futures_util::stream::pending()),
            video.slot.clone(),
            VideoSource::ScreenShare,
            wanted,
            changed.clone(),
        ));
        soon("the request", changed.notified()).await;
        assert_eq!(video.changed(), Some(Wanted::Whole));
        task.abort();
    }

    /// The clock is paused: the 5 seconds after which a video nobody looks at
    /// is paused pass at once.
    #[tokio::test(start_paused = true)]
    async fn nobody_listens_to_a_track_that_is_paused() {
        let (mut video, wanted) = RemoteVideo::new("@mia:x".into());
        let changed = Arc::new(Notify::new());
        // Every listener has a clone of the receiver, and there is one here.
        let (sender, frames) = async_channel::unbounded::<VideoFrame>();
        let listening = move || sender.receiver_count() > 1;
        let task = tokio::spawn(receive_video(
            move || Some(Box::pin(frames.clone())),
            video.slot.clone(),
            VideoSource::ScreenShare,
            wanted,
            changed.clone(),
        ));
        tokio::task::yield_now().await;
        assert!(!listening(), "nobody has asked yet");
        video.slot.request(drawn(8, 8));
        soon("the request", changed.notified()).await;
        assert_eq!(video.changed(), Some(Wanted::Whole));
        assert!(listening());
        soon("the pause", changed.notified()).await;
        assert_eq!(video.changed(), Some(Wanted::Paused));
        assert!(!listening(), "it is too late once the pause is asked for");
        task.abort();
    }
}
