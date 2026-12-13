//! The one video that plays at a time: downloading, the decoder thread, the
//! sound (through the same audio player as audio messages, so a video and a
//! voice message never play together), play/pause, seeking, muting and the
//! timer that puts the frame that is due on screen. The views only ask
//! [`playback`] and call the actions here.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use diddy_audio::{TrackHandle, TrackPcm, decode_track};
use diddy_core::{FetchFormat, MediaContent, MediaSourceRef};
use diddy_video::{FrameQueue, PlaybackClock, VideoFile, VideoFrame, VideoStream};
use gpui::{App, AppContext as _, Global, RenderImage, Window};
use image::{Frame, RgbaImage};

use crate::audio::Audio;
use crate::audio_model::{at_fraction, decode_hint};
use crate::state::AppState;
use crate::video_model::{FRAME_TICK, POSITION_REFRESH, decode_size, merged_size, sound_lost};

/// What the player of one video shows.
#[derive(Clone)]
pub enum VideoPlayback {
    /// Not started, or played to the end.
    Idle,
    /// Downloading and opening.
    Loading,
    Failed(String),
    Active {
        position: Duration,
        duration: Duration,
        paused: bool,
        /// The frame on screen; `None` until the first one is decoded.
        frame: Option<Arc<RenderImage>>,
    },
}

struct Current {
    source: MediaSourceRef,
    stream: VideoStream,
    duration: Duration,
    /// The decoded sound track, if the video has one Diddy can play.
    pcm: Option<TrackPcm>,
    /// The sound while it plays: its position is the clock.
    sound: Option<TrackHandle>,
    /// The clock without sound, kept in step with the sound while there is one.
    clock: PlaybackClock,
    paused: bool,
    queue: FrameQueue,
    image: Option<Arc<RenderImage>>,
    /// Whether `image` has been painted, so it has to leave the window's atlas.
    painted: bool,
    /// The largest frame size asked for, in device pixels.
    size: (u32, u32),
}

#[derive(Default)]
struct VideoUi {
    current: Option<Current>,
    loading: Vec<MediaSourceRef>,
    failed: HashMap<MediaSourceRef, String>,
    muted: bool,
    /// A position bar being dragged: which video and where the pointer is.
    scrub: Option<(MediaSourceRef, f32)>,
    /// Painted frames that were replaced; the next paint takes them out of
    /// the window.
    stale: Vec<Arc<RenderImage>>,
    /// Sizes the players of the current video were painted at since the
    /// last tick.
    wanted: Option<(u32, u32)>,
    ticking: bool,
}

impl Global for VideoUi {}

/// Painted frames kept for removal at most; beyond that (no player painted
/// for a long time) the oldest are let go.
const MAX_STALE: usize = 8;
/// Frames pulled from the decoder thread ahead of the clock.
const QUEUED: usize = 2;

impl VideoUi {
    fn active(&self, source: &MediaSourceRef) -> Option<&Current> {
        self.current.as_ref().filter(|c| &c.source == source)
    }

    fn retire(&mut self, image: Option<Arc<RenderImage>>, painted: bool) {
        if let Some(image) = image.filter(|_| painted) {
            self.stale.push(image);
            if self.stale.len() > MAX_STALE {
                self.stale.remove(0);
            }
        }
    }

    fn stop_current(&mut self) {
        if let Some(current) = self.current.take() {
            if let Some(sound) = &current.sound {
                sound.stop();
            }
            self.retire(current.image, current.painted);
        }
    }
}

impl Current {
    fn position(&self, now: Instant) -> Duration {
        match &self.sound {
            Some(sound) if !sound.starting() && !sound.finished() => sound.position(),
            _ => self.clock.position(now),
        }
        .min(self.duration)
    }
}

pub fn playback(source: &MediaSourceRef, cx: &mut App) -> VideoPlayback {
    let ui = cx.default_global::<VideoUi>();
    if let Some(current) = ui.active(source) {
        return VideoPlayback::Active {
            position: current.position(Instant::now()),
            duration: current.duration,
            paused: current.paused,
            frame: current.image.clone(),
        };
    }
    if ui.loading.contains(source) {
        return VideoPlayback::Loading;
    }
    match ui.failed.get(source) {
        Some(error) => VideoPlayback::Failed(error.clone()),
        None => VideoPlayback::Idle,
    }
}

pub fn muted(cx: &mut App) -> bool {
    cx.default_global::<VideoUi>().muted
}

/// Where a dragged bar of this video is, 0..1, while the pointer is down.
pub fn scrubbing(source: &MediaSourceRef, cx: &mut App) -> Option<f32> {
    cx.default_global::<VideoUi>()
        .scrub
        .as_ref()
        .filter(|(scrubbed, _)| scrubbed == source)
        .map(|(_, fraction)| *fraction)
}

pub fn begin_scrub(source: &MediaSourceRef, fraction: f32, cx: &mut App) {
    cx.default_global::<VideoUi>().scrub = Some((source.clone(), fraction));
    cx.refresh_windows();
}

pub fn move_scrub(source: &MediaSourceRef, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    if let Some((scrubbed, position)) = &mut ui.scrub
        && scrubbed == source
    {
        *position = fraction;
        cx.refresh_windows();
    }
}

/// Lets go of the bar and jumps to where it was dropped.
pub fn end_scrub(media: &MediaContent, fraction: f32, cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    if ui
        .scrub
        .take()
        .is_some_and(|(source, _)| source == media.source)
    {
        seek(media, fraction, cx);
    }
}

/// Plays, pauses or resumes the video.
pub fn toggle(media: &MediaContent, cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    let now = Instant::now();
    if let Some(current) = ui.current.as_mut().filter(|c| c.source == media.source) {
        current.paused = !current.paused;
        if current.paused {
            current.clock.pause(now);
            if let Some(sound) = &current.sound {
                sound.pause();
            }
        } else {
            current.clock.resume(now);
            if let Some(sound) = &current.sound {
                sound.resume();
            }
        }
        cx.refresh_windows();
        return;
    }
    if ui.loading.contains(&media.source) {
        return;
    }
    start(media, Duration::ZERO, cx);
}

/// Jumps to `fraction` of the video, starting it if it is not playing.
pub fn seek(media: &MediaContent, fraction: f32, cx: &mut App) {
    let player = cx.try_global::<Audio>().map(|audio| audio.player.clone());
    let ui = cx.default_global::<VideoUi>();
    let now = Instant::now();
    if let Some(current) = ui.current.as_mut().filter(|c| c.source == media.source) {
        let target = at_fraction(fraction, current.duration);
        current.stream.seek(target);
        current.queue.clear();
        current.clock.seek(target, now);
        let seeked = current
            .sound
            .as_ref()
            .is_some_and(|sound| sound.seek(target));
        if !seeked {
            // The sound had played to its end (or there is none): it starts
            // again where the picture is, if it reaches that far.
            current.sound = None;
            if let Some(pcm) = current.pcm.as_ref().filter(|pcm| target < pcm.duration())
                && let Some(player) = &player
            {
                let handle = player.play_track(pcm.clone(), target, 1.0);
                handle.set_volume(if ui.muted { 0. } else { 1. });
                if current.paused {
                    handle.pause();
                }
                current.sound = Some(handle);
            }
        }
        cx.refresh_windows();
        return;
    }
    if ui.loading.contains(&media.source) {
        return;
    }
    let duration = Duration::from_millis(media.duration_ms.unwrap_or(0));
    start(media, at_fraction(fraction, duration), cx);
}

pub fn toggle_mute(cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    ui.muted = !ui.muted;
    let volume = if ui.muted { 0. } else { 1. };
    if let Some(sound) = ui.current.as_ref().and_then(|c| c.sound.as_ref()) {
        sound.set_volume(volume);
    }
    cx.refresh_windows();
}

/// Called while painting a player of `source` at `size` device pixels: the
/// decoder makes frames big enough for the largest player, and replaced
/// frames leave the window.
pub fn painted(source: &MediaSourceRef, size: (f32, f32), window: &mut Window, cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    for image in ui.stale.drain(..) {
        let _ = window.drop_image(image);
    }
    if let Some(current) = ui.current.as_mut().filter(|c| &c.source == source) {
        current.painted |= current.image.is_some();
        let size = decode_size(size);
        ui.wanted = Some(merged_size(ui.wanted, size));
    }
}

/// Downloads, opens and starts the video at `start`.
fn start(media: &MediaContent, start: Duration, cx: &mut App) {
    let source = media.source.clone();
    let ui = cx.default_global::<VideoUi>();
    ui.failed.remove(&source);
    ui.loading.push(source.clone());
    let size = ui
        .current
        .as_ref()
        .map(|c| c.size)
        .or(ui.wanted)
        .unwrap_or(decode_size((800., 720.)));
    cx.refresh_windows();
    let core = AppState::global(cx).read(cx).core();
    let request = core.fetch_media_source(source.clone(), FetchFormat::File);
    let hint = decode_hint(&media.filename, media.mimetype.as_deref());
    cx.spawn(async move |cx| {
        let opened = async {
            let bytes = request.await?;
            cx.background_spawn(async move {
                let file = VideoFile::open(bytes.clone())?;
                let stream = VideoStream::start(file, start, size)?;
                // A video without sound (or with one Diddy cannot decode)
                // still plays.
                let pcm = match decode_track(bytes, &hint) {
                    Ok(pcm) => Some(pcm),
                    Err(error) => {
                        tracing::debug!("a video plays without sound: {error:#}");
                        None
                    }
                };
                anyhow::Ok((stream, pcm))
            })
            .await
        }
        .await;
        cx.update(|cx| {
            let ui = cx.default_global::<VideoUi>();
            ui.loading.retain(|loading| *loading != source);
            match opened {
                Ok((stream, pcm)) => play(source, stream, pcm, start, size, cx),
                Err(error) => {
                    tracing::warn!("playing a video failed: {error:#}");
                    ui.failed.insert(source, format!("{error:#}"));
                    cx.refresh_windows();
                }
            }
        });
    })
    .detach();
}

fn play(
    source: MediaSourceRef,
    stream: VideoStream,
    pcm: Option<TrackPcm>,
    start: Duration,
    size: (u32, u32),
    cx: &mut App,
) {
    let player = cx.try_global::<Audio>().map(|audio| audio.player.clone());
    let ui = cx.default_global::<VideoUi>();
    ui.stop_current();
    let volume = if ui.muted { 0. } else { 1. };
    let sound = pcm
        .as_ref()
        .filter(|pcm| start < pcm.duration())
        .zip(player)
        .map(|(pcm, player)| {
            let handle = player.play_track(pcm.clone(), start, 1.0);
            handle.set_volume(volume);
            handle
        });
    let mut clock = PlaybackClock::paused_at(start);
    clock.resume(Instant::now());
    ui.current = Some(Current {
        source,
        duration: stream.info().duration,
        stream,
        pcm,
        sound,
        clock,
        paused: false,
        queue: FrameQueue::default(),
        image: None,
        painted: false,
        size,
    });
    ensure_ticker(cx);
    cx.refresh_windows();
}

pub(crate) fn to_image(frame: VideoFrame) -> Option<Arc<RenderImage>> {
    // The decoder hands over BGRA, which is what GPUI paints.
    let buffer = RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

/// One step of the current video: follows the sound or the clock, takes the
/// frame that is due and notices the end. Returns whether something changed
/// on screen (a new frame, or the video stopped) and whether it still plays.
fn step(ui: &mut VideoUi, now: Instant) -> (bool, bool) {
    let wanted = ui.wanted.take();
    let Some(current) = ui.current.as_mut() else {
        return (false, false);
    };
    if let Some(size) = wanted
        && size != current.size
    {
        current.size = size;
        current.stream.set_max_size(size);
    }
    // The sound sets the pace while it plays; the clock carries on after it
    // ends (a shorter sound track) or when there is no audio output.
    let mut lost = false;
    if let Some(sound) = &current.sound {
        if sound.unavailable() {
            current.sound = None;
        } else if sound.finished() {
            let length = current
                .pcm
                .as_ref()
                .map_or(Duration::ZERO, TrackPcm::duration);
            lost = sound_lost(current.clock.position(now), length);
            current.sound = None;
        } else if !sound.starting() {
            current.clock.seek(sound.position(), now);
        }
    }
    if lost {
        // Another track (a voice message) took the speakers.
        ui.stop_current();
        return (true, false);
    }
    while current.queue.len() < QUEUED {
        match current.stream.try_frame() {
            Some(frame) => current.queue.push(frame),
            None => break,
        }
    }
    let position = current.position(now);
    let mut changed = false;
    let mut retired = None;
    if let Some(frame) = current.queue.take_due(position)
        && let Some(image) = to_image(frame)
    {
        let old = current.image.replace(image);
        retired = Some((old, std::mem::replace(&mut current.painted, false)));
        changed = true;
    }
    let ended =
        current.stream.decoded_all() && current.queue.is_empty() && position >= current.duration;
    if let Some((old, painted)) = retired {
        ui.retire(old, painted);
    }
    if ended {
        ui.stop_current();
        return (true, false);
    }
    (changed, true)
}

/// Keeps putting frames on screen while a video plays.
fn ensure_ticker(cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    if std::mem::replace(&mut ui.ticking, true) {
        return;
    }
    cx.spawn(async move |cx| {
        let mut last_refresh = Instant::now();
        loop {
            cx.background_executor().timer(FRAME_TICK).await;
            let keep_going = cx.update(|cx| {
                let ui = cx.default_global::<VideoUi>();
                let now = Instant::now();
                let (changed, playing) = step(ui, now);
                if !playing {
                    ui.ticking = false;
                }
                // A new frame, or now and then the position of a video
                // whose picture stands still.
                let running = ui.current.as_ref().is_some_and(|c| !c.paused);
                // The last frame may never be painted again (end of video,
                // or the user switched rooms). Release it on this tick.
                for image in std::mem::take(&mut ui.stale) {
                    cx.drop_image(image, None);
                }
                if changed || (running && now - last_refresh >= POSITION_REFRESH) {
                    last_refresh = now;
                    cx.refresh_windows();
                }
                playing
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}
