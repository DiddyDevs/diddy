use std::sync::Arc;
use std::time::Instant;

use diddy_rtc::media::{I420Buffer, VideoFrame, VideoRotation};
use futures_util::{Stream, StreamExt as _};
use livekit::webrtc::video_frame::{BoxVideoFrame, I420Buffer as NativeI420, VideoBuffer as _};
use tokio::sync::{Notify, watch};

use crate::rtc::livekit::frames::rotation_from_native;
use crate::video::{self, I420, Planar};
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

/// A decoded picture, kept as it came until a viewer wants to see it: nothing
/// is copied or converted for a picture that is never painted.
pub(crate) trait Decoded {
    /// Its size once it is turned upright.
    fn display_size(&self) -> (u32, u32);
    /// Upright and converted in `size`. `None` if it is broken.
    fn picture(&self, size: (u32, u32)) -> Option<view::VideoFrame>;
    /// The picture itself, if it has planes that can be shown as they are.
    fn planar(self: Arc<Self>) -> Option<Arc<dyn Planar>> {
        None
    }
}

/// What the viewer gets of `frame`: the decoder's planes if its graphics card converts them, pixels
/// otherwise. `None` if the frame is broken.
fn shown<F: Decoded>(
    frame: &Arc<F>,
    size: (u32, u32),
    accepts_planes: bool,
) -> Option<view::VideoFrame> {
    if accepts_planes
        && video::is_for_graphics_card(size)
        && let Some(picture) = frame.clone().planar()
        && picture.planes().is_some_and(|planes| planes.is_whole())
    {
        return Some(view::VideoFrame {
            planes: Some(picture),
            ..view::VideoFrame::new(size.0, size.1, Vec::new())
        });
    }
    frame.picture(size)
}

/// As libwebrtc hands it out, which refers to the decoder's buffer.
impl Decoded for BoxVideoFrame {
    fn display_size(&self) -> (u32, u32) {
        let size = (self.buffer.width(), self.buffer.height());
        oriented(size, rotation_from_native(self.rotation))
    }

    fn picture(&self, size: (u32, u32)) -> Option<view::VideoFrame> {
        // A picture that a decoder of the system left in its own format is
        // converted to I420 first.
        let converted;
        let buffer = match self.buffer.as_i420() {
            Some(buffer) => buffer,
            None => {
                converted = self.buffer.to_i420();
                &converted
            }
        };
        upright(&borrowed(buffer), rotation_from_native(self.rotation), size)
    }

    /// Turned pictures and those in other formats are left to the processor.
    fn planar(self: Arc<Self>) -> Option<Arc<dyn Planar>> {
        let as_it_is = rotation_from_native(self.rotation) == VideoRotation::Deg0
            && self.buffer.as_i420().is_some();
        as_it_is.then_some(self as Arc<dyn Planar>)
    }
}

impl Planar for BoxVideoFrame {
    fn planes(&self) -> Option<I420<'_>> {
        self.buffer.as_i420().map(borrowed)
    }
}

fn borrowed(buffer: &NativeI420) -> I420<'_> {
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y, u, v) = buffer.data();
    I420 {
        width: buffer.width(),
        height: buffer.height(),
        y,
        u,
        v,
        stride_y,
        stride_u,
        stride_v,
    }
}

/// Feeds a remote video track into the slot the UI asks for frames, and says in
/// `wanted` what of it is needed. `changed` hears when that changes.
///
/// `open` listens to the track, which happens only while somebody looks. The SDK
/// disables the track of a paused video; with a listener on it, libwebrtc would
/// make a black picture of the video's full size for it and keep that for as
/// long as the track, which outlives the call.
pub(crate) async fn receive_video<F: Decoded, S: Stream<Item = F> + Unpin>(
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
    let mut newest: Option<Arc<F>> = None;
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
                demand.arrived(frame.display_size());
                newest = Some(Arc::new(frame));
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
            && let Some(picture) = newest
                .as_ref()
                .and_then(|frame| shown(frame, size, slot.accepts_planes()))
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
    let image = I420 {
        width: buffer.width,
        height: buffer.height,
        y: &buffer.data_y,
        u: &buffer.data_u,
        v: &buffer.data_v,
        stride_y: buffer.stride_y,
        stride_u: buffer.stride_u,
        stride_v: buffer.stride_v,
    };
    upright(&image, frame.rotation, size)
}

/// Converts `image` in `size`, which is the size it has once turned by
/// `rotation`.
fn upright(
    image: &I420<'_>,
    rotation: VideoRotation,
    size: (u32, u32),
) -> Option<view::VideoFrame> {
    let picture = video::i420_to_bgra(image, oriented(size, rotation))?;
    if rotation == VideoRotation::Deg0 {
        return Some(picture);
    }
    // Turn only the pixels that will be displayed, after downscaling.
    let (width, height) = oriented((picture.width, picture.height), rotation);
    let mut bgra = vec![0; picture.bgra.len()];
    let (w, h) = (picture.width as usize, picture.height as usize);
    for (i, pixel) in picture.bgra.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        let dest = match rotation {
            VideoRotation::Deg90 => x * h + (h - 1 - y),
            VideoRotation::Deg180 => w * h - 1 - i,
            VideoRotation::Deg270 => (w - 1 - x) * h + y,
            VideoRotation::Deg0 => unreachable!(),
        };
        bgra[dest * 4..dest * 4 + 4].copy_from_slice(pixel);
    }
    Some(view::VideoFrame::new(width, height, bgra))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use livekit::webrtc::video_frame::{
        NV12Buffer, VideoFrame as NativeVideoFrame, VideoRotation as NativeRotation,
    };

    use super::*;
    use crate::rtc::livekit::frames::to_native;
    use crate::view::Drawn;

    impl Decoded for VideoFrame {
        fn display_size(&self) -> (u32, u32) {
            display_size(self)
        }

        fn picture(&self, size: (u32, u32)) -> Option<view::VideoFrame> {
            convert(self, size)
        }
    }

    fn boxed(frame: &VideoFrame) -> BoxVideoFrame {
        let native = to_native(frame).expect("a whole picture");
        NativeVideoFrame {
            rotation: native.rotation,
            timestamp_us: native.timestamp_us,
            frame_metadata: None,
            buffer: Box::new(native.buffer),
        }
    }

    #[test]
    fn a_picture_kept_in_libwebrtc_looks_like_a_copied_one() {
        let mut copied = frame(34, 18);
        for (i, y) in copied.buffer.data_y.iter_mut().enumerate() {
            *y = (i % 220) as u8 + 16;
        }
        for rotation in [
            VideoRotation::Deg0,
            VideoRotation::Deg90,
            VideoRotation::Deg180,
            VideoRotation::Deg270,
        ] {
            copied.rotation = rotation;
            let kept = boxed(&copied);
            let (width, height) = display_size(&copied);
            assert_eq!(kept.display_size(), (width, height));
            for size in [(width, height), (width / 2, height / 2)] {
                let shown = kept.picture(size).expect("converts");
                let expected = convert(&copied, size).expect("converts");
                assert_eq!((shown.width, shown.height), size);
                assert_eq!(shown.bgra, expected.bgra, "{rotation:?} in {size:?}");
            }
        }
    }

    #[test]
    fn a_picture_in_the_format_of_a_system_decoder_is_shown_too() {
        let mut buffer = NV12Buffer::new(16, 8);
        let (y, uv) = buffer.data_mut();
        y.fill(235);
        uv.fill(128);
        let frame: BoxVideoFrame = NativeVideoFrame {
            rotation: NativeRotation::VideoRotation90,
            timestamp_us: 0,
            frame_metadata: None,
            buffer: Box::new(buffer),
        };
        assert_eq!(frame.display_size(), (8, 16));
        let shown = frame.picture((8, 16)).expect("converts");
        assert_eq!((shown.width, shown.height), (8, 16));
        assert!(shown.bgra.chunks(4).all(|p| p == [255, 255, 255, 255]));
    }

    #[test]
    fn a_viewer_that_converts_planes_gets_those_of_the_decoder() {
        let (size, small) = ((320, 180), (128, 72));
        let decoded = Arc::new(boxed(&frame(size.0, size.1)));
        let picture = shown(&decoded, size, true).expect("whole");
        assert_eq!((picture.width, picture.height), size);
        assert!(picture.bgra.is_empty());
        let planes = picture.planes.as_ref().and_then(|planes| planes.planes());
        let own = decoded.buffer.as_i420().expect("I420");
        // The decoder's memory, not a copy of it.
        assert!(std::ptr::eq(planes.expect("planes").y, own.data().0));

        let converted = |frame: &Arc<BoxVideoFrame>, size, accepts| {
            let picture = shown(frame, size, accepts).expect("converts");
            picture.planes.is_none() && !picture.bgra.is_empty()
        };
        assert!(converted(&decoded, size, false), "nobody asked for planes");
        assert!(converted(&decoded, small, true), "too small");
        let mut turned = frame(size.0, size.1);
        turned.rotation = VideoRotation::Deg90;
        assert!(converted(&Arc::new(boxed(&turned)), (size.1, size.0), true));
        let other: BoxVideoFrame = NativeVideoFrame {
            rotation: NativeRotation::VideoRotation0,
            timestamp_us: 0,
            frame_metadata: None,
            buffer: Box::new(NV12Buffer::new(size.0, size.1)),
        };
        assert!(converted(&Arc::new(other), size, true), "another format");
    }

    #[test]
    fn the_decoder_gets_its_picture_back() {
        let slot = FrameSlot::new();
        slot.accept_planes(true);
        let decoded = Arc::new(boxed(&frame(320, 180)));
        let show = || {
            let picture = shown(&decoded, (320, 180), slot.accepts_planes());
            slot.publish(picture.expect("whole"));
        };
        show();
        assert_eq!(Arc::strong_count(&decoded), 2);
        // A newer one takes its place.
        show();
        assert_eq!(Arc::strong_count(&decoded), 2);
        slot.release();
        assert_eq!(Arc::strong_count(&decoded), 1);
        assert!(!slot.accepts_planes(), "the next viewer has to say so");
    }

    /// A picture that says which one it is and counts how often it is converted.
    struct Counted(u8, Arc<AtomicUsize>);

    impl Decoded for Counted {
        fn display_size(&self) -> (u32, u32) {
            (8, 8)
        }

        fn picture(&self, _: (u32, u32)) -> Option<view::VideoFrame> {
            self.1.fetch_add(1, Ordering::Relaxed);
            Some(view::VideoFrame::new(1, 1, vec![self.0; 4]))
        }
    }

    #[tokio::test]
    async fn only_a_picture_that_is_asked_for_is_converted() {
        let (video, wanted) = RemoteVideo::new("@mia:x".into());
        video.slot.request(drawn(8, 8));
        let converted = Arc::new(AtomicUsize::new(0));
        let (sender, frames) = async_channel::unbounded();
        let task = tokio::spawn(receive_video(
            move || Some(Box::pin(frames.clone())),
            video.slot.clone(),
            VideoSource::Camera,
            wanted,
            Arc::new(Notify::new()),
        ));
        let send = async |number| {
            let frame = Counted(number, converted.clone());
            assert!(sender.send(frame).await.is_ok(), "the task runs");
        };
        send(1).await;
        assert_eq!(soon("the first", picture(&video.slot)).await.bgra[0], 1);
        for number in 2..=4 {
            send(number).await;
        }
        soon("the others", async {
            while !sender.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert_eq!(converted.load(Ordering::Relaxed), 1, "nobody asked again");
        video.slot.request(drawn(8, 8));
        assert_eq!(soon("the newest", picture(&video.slot)).await.bgra[0], 4);
        assert_eq!(converted.load(Ordering::Relaxed), 2);
        task.abort();
    }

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
            || Some(futures_util::stream::pending::<VideoFrame>()),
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
