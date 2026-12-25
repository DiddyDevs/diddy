//! Memory measurement of a screen share against a real LiveKit server, for
//! #678. Not run by `cargo test`: it needs `livekit-server --dev` and two
//! tokens (see `LK_URL`, `LK_PUBLISH_TOKEN`, `LK_VIEW_TOKEN` below).
//!
//! ```sh
//! livekit-server --dev &
//! LK_URL=ws://127.0.0.1:7880 LK_PUBLISH_TOKEN=<jwt> LK_VIEW_TOKEN=<jwt> \
//!   MALLOC_ARENA_MAX=4 MALLOC_MMAP_THRESHOLD_=131072 \
//!   cargo test -p diddy-call --profile ci -- --ignored --nocapture share_memory
//! ```
//!
//! One process publishes a synthetic 15 fps screen at `LK_SHARE_SIZE`
//! (`WIDTHxHEIGHT`, default 2560x1440) through the same conversion the screen
//! capturer uses, and another room in the same process watches it through the
//! same decode, conversion and slot the call view uses. Resident memory is
//! printed after each phase.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use livekit::options::{TrackPublishOptions, VideoCodec};
use livekit::prelude::*;
use livekit::track::VideoQuality;
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::video_frame::{
    I420Buffer as LkI420Buffer, VideoBuffer, VideoFrame as LkFrame, VideoRotation,
};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;

use crate::share_quality::{self, SHARE_FPS};
use crate::video::FRAME_INTERVAL_MS;
use crate::video_demand::Wanted;
use crate::view::{Drawn, FrameSlot, VideoSource};

/// Counts the bytes Rust code holds, so the rest of the resident memory can be
/// attributed to libwebrtc and the system libraries (they use `malloc`).
struct Counting;
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);

#[allow(unsafe_code)]
// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size() as u64, Ordering::Relaxed) + layout.size() as u64;
        PEAK.fetch_max(live, Ordering::Relaxed);
        unsafe { std::alloc::System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        LIVE.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let live = LIVE.fetch_add(new_size as u64, Ordering::Relaxed) + new_size as u64
            - layout.size() as u64;
        LIVE.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        PEAK.fetch_max(live, Ordering::Relaxed);
        unsafe { std::alloc::System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn status_kib(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|line| {
            line.strip_prefix(field)?
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

/// With an `LD_PRELOAD`ed allocation tracer (`BIGMALLOC_TRIGGER`, `BIGMALLOC_OUT`),
/// asks it for the large live allocations by call stack.
fn dump_allocations(phase: &str) {
    let (Ok(trigger), Ok(out)) = (
        std::env::var("BIGMALLOC_TRIGGER"),
        std::env::var("BIGMALLOC_OUT"),
    ) else {
        return;
    };
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&out)
    {
        let _ = writeln!(file, "##### {phase}");
    }
    let _ = std::fs::write(&trigger, "");
    while std::path::Path::new(&trigger).exists() {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn report(phase: &str) {
    dump_allocations(phase);
    let threads = status_kib("Threads:");
    println!(
        "MEM {phase:<34} rss {:>4} MiB  anon {:>4} MiB  peak {:>4} MiB  rust live {:>3} peak {:>3} MiB  threads {threads}",
        status_kib("VmRSS:") / 1024,
        status_kib("RssAnon:") / 1024,
        status_kib("VmHWM:") / 1024,
        LIVE.load(Ordering::Relaxed) >> 20,
        PEAK.load(Ordering::Relaxed) >> 20,
    );
}

/// A screen full of text-like noise that scrolls, so the encoder has real work.
struct Screen {
    bgra: Vec<u8>,
    width: usize,
    height: usize,
    tick: usize,
}

impl Screen {
    fn new(width: usize, height: usize) -> Self {
        let mut seed = 0x1234_5678_u32;
        let mut bgra = vec![255_u8; width * height * 4];
        for row in 0..height {
            for col in 0..width {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let ink = (row / 18) % 2 == 0 && (seed >> 28) < 5 && (col / 9) % 3 != 2;
                if ink {
                    let at = (row * width + col) * 4;
                    bgra[at..at + 3].copy_from_slice(&[40, 40, 40]);
                }
            }
        }
        Self {
            bgra,
            width,
            height,
            tick: 0,
        }
    }

    fn scroll(&mut self) {
        let stride = self.width * 4;
        self.bgra.rotate_left(stride * 6);
        self.tick += 1;
        // A moving cursor-sized blob.
        let x = (self.tick * 13) % (self.width - 24);
        let y = (self.tick * 7) % (self.height - 24);
        for row in 0..24 {
            let at = ((y + row) * self.width + x) * 4;
            self.bgra[at..at + 96].fill(0);
        }
    }
}

/// What `LiveKitLocalTrack::capture_video` of the transport does.
fn capture_like_transport(source: &NativeVideoSource, frame: &matrix_rtc_transport::VideoFrame) {
    let b = &frame.buffer;
    let mut out = LkI420Buffer::new(b.width, b.height);
    let (sy, su, sv) = out.strides();
    let (dy, du, dv) = out.data_mut();
    let (cw, ch) = (b.width.div_ceil(2) as usize, b.height.div_ceil(2) as usize);
    let copy = |dst: &mut [u8], ds: u32, src: &[u8], ss: u32, w: usize, rows: usize| {
        for row in 0..rows {
            dst[row * ds as usize..][..w].copy_from_slice(&src[row * ss as usize..][..w]);
        }
    };
    copy(
        dy,
        sy,
        &b.data_y,
        b.stride_y,
        b.width as usize,
        b.height as usize,
    );
    copy(du, su, &b.data_u, b.stride_u, cw, ch);
    copy(dv, sv, &b.data_v, b.stride_v, cw, ch);
    source.capture_frame(&LkFrame {
        rotation: VideoRotation::VideoRotation0,
        timestamp_us: frame.timestamp_us,
        frame_metadata: None,
        buffer: out,
    });
}

/// What `to_media_video_frame` of the transport does to a decoded frame.
fn media_frame(
    frame: &livekit::webrtc::video_frame::BoxVideoFrame,
) -> matrix_rtc_transport::I420Buffer {
    let i420 = frame.buffer.to_i420();
    let (stride_y, stride_u, stride_v) = i420.strides();
    let (y, u, v) = i420.data();
    matrix_rtc_transport::I420Buffer {
        width: i420.width(),
        height: i420.height(),
        data_y: y.to_vec(),
        stride_y,
        data_u: u.to_vec(),
        stride_u,
        data_v: v.to_vec(),
        stride_v,
    }
}

fn room_options() -> RoomOptions {
    let mut options = RoomOptions::default();
    options.dynacast = true;
    options.single_peer_connection = false;
    options
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a LiveKit server, see the module comment"]
async fn share_memory() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let (url, publish_token, view_token) =
        (env("LK_URL"), env("LK_PUBLISH_TOKEN"), env("LK_VIEW_TOKEN"));
    let (width, height) = std::env::var("LK_SHARE_SIZE")
        .ok()
        .and_then(|size| {
            let (w, h) = size.split_once('x')?;
            Some((w.parse::<usize>().ok()?, h.parse::<usize>().ok()?))
        })
        .unwrap_or((2560, 1440));
    let phase_secs: u64 = std::env::var("LK_PHASE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(25);
    let watch = std::env::var("LK_WATCH").map_or(true, |v| v != "0");

    report("start");
    let (publisher, _events) = Room::connect(&url, &publish_token, room_options())
        .await
        .expect("publisher connects");
    let (viewer, mut view_events) = Room::connect(&url, &view_token, room_options())
        .await
        .expect("viewer connects");
    report("two rooms connected");

    let source_size = share_quality::share_source();
    let source = NativeVideoSource::new(
        VideoResolution {
            width: source_size.width,
            height: source_size.height,
        },
        true,
    );
    let track =
        LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source.clone()));
    let encoding = share_quality::share_encoding(false);
    let mut options = TrackPublishOptions {
        source: TrackSource::Screenshare,
        simulcast: false,
        video_codec: match std::env::var("LK_CODEC").as_deref() {
            Ok("h264") => VideoCodec::H264,
            Ok("vp9") => VideoCodec::VP9,
            Ok("av1") => VideoCodec::AV1,
            _ => VideoCodec::VP8,
        },
        video_encoding: Some(livekit::options::VideoEncoding {
            max_bitrate: encoding.max_bitrate_bps.unwrap(),
            max_framerate: f64::from(encoding.max_framerate.unwrap()),
        }),
        ..Default::default()
    };
    // The app's own choice, unless asked for the old one.
    options.simulcast = match std::env::var("LK_SIMULCAST").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => share_quality::share_publish_options(false).simulcast,
    };
    publisher
        .local_participant()
        .publish_track(LocalTrack::Video(track), options)
        .await
        .expect("publishes");
    report("track published");

    // The capture thread: the app's own conversion, then the transport's copy.
    let stop = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicU64::new(0));
    let capture = {
        let (stop, sent) = (stop.clone(), sent.clone());
        std::thread::spawn(move || {
            let mut screen = Screen::new(width, height);
            let started = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                screen.scroll();
                if let Some(mut frame) = super::to_i420(
                    &screen.bgra,
                    width as u32,
                    height as u32,
                    (width * 4) as u32,
                ) {
                    frame.timestamp_us = started.elapsed().as_micros() as i64;
                    capture_like_transport(&source, &frame);
                    sent.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(1000 / u64::from(SHARE_FPS)));
            }
        })
    };
    tokio::time::sleep(Duration::from_secs(phase_secs)).await;
    report("publishing only");

    // The viewer: decode, copy, convert and a slot polled like the call view.
    let slot = FrameSlot::new();
    let shown = Arc::new(AtomicU64::new(0));
    let polling = std::env::var("LK_UI").map_or(true, |v| v != "0");
    if watch {
        let task_slot = slot.clone();
        let mut subscribed = None;
        while subscribed.is_none() {
            match tokio::time::timeout(Duration::from_secs(20), view_events.recv())
                .await
                .expect("a track in time")
            {
                Some(RoomEvent::TrackPublished { publication, .. }) => {
                    publication.set_subscribed(true);
                    publication.set_video_quality(VideoQuality::High);
                }
                Some(RoomEvent::TrackSubscribed {
                    track: RemoteTrack::Video(track),
                    ..
                }) => subscribed = Some(track),
                Some(_) => {}
                None => panic!("the viewer's events ended"),
            }
        }
        let track = subscribed.unwrap();
        // How wide the share is on the screen: all of it, unless told otherwise.
        let width = std::env::var("LK_VIEW_WIDTH")
            .ok()
            .and_then(|w| w.parse().ok())
            .unwrap_or(2560);
        let drawn = Drawn {
            width,
            height: width * 9 / 16,
            fills: false,
        };
        let open = move || {
            let frames = NativeVideoStream::new(track.rtc_track()).map(|frame| {
                matrix_rtc_transport::VideoFrame {
                    buffer: media_frame(&frame),
                    rotation: matrix_rtc_transport::VideoRotation::Deg0,
                    timestamp_us: frame.timestamp_us,
                }
            });
            Some(frames.boxed())
        };
        // The session's own loop: it converts only while the slot is asked for frames.
        tokio::spawn(crate::session::receive_video(
            open,
            task_slot,
            VideoSource::ScreenShare,
            tokio::sync::watch::channel(Wanted::Paused).0,
            Arc::default(),
        ));
        // The painting side: keeps the last picture, as the call view's image.
        let poll_slot = slot.clone();
        let shown = shown.clone();
        std::thread::spawn(move || {
            let mut painted = None;
            loop {
                if !polling {
                    std::thread::sleep(Duration::from_millis(FRAME_INTERVAL_MS));
                    continue;
                }
                poll_slot.request(drawn);
                if let Some(frame) = poll_slot.take_latest() {
                    painted = Some(frame);
                    shown.fetch_add(1, Ordering::Relaxed);
                }
                let _ = &painted;
                std::thread::sleep(Duration::from_millis(FRAME_INTERVAL_MS));
            }
        });
        tokio::time::sleep(Duration::from_secs(phase_secs)).await;
        report("publishing + watching");
        tokio::time::sleep(Duration::from_secs(phase_secs)).await;
        report("publishing + watching (later)");
    }
    println!(
        "frames sent {} shown {}",
        sent.load(Ordering::Relaxed),
        shown.load(Ordering::Relaxed)
    );
    stop.store(true, Ordering::Relaxed);
    capture.join().unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    report("capture stopped");
    let _ = yuv_helper::argb_to_i420;
    publisher.close().await.ok();
    viewer.close().await.ok();
}
