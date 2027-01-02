//! The one video that plays at a time: downloading, the decoder thread, the
//! sound (through the same audio player as audio messages, so a video and a
//! voice message never play together), play/pause, seeking, muting and the
//! timer that puts the frame that is due on screen. The views only ask
//! [`playback`] and call the actions here.
//!
//! A video plays while it downloads (#640): it opens once its header has
//! arrived, starts with a second of it there and waits whenever playing
//! catches up with the download.

use std::collections::HashMap;
use std::sync::Arc;
use web_time::{Duration, Instant};

use diddy_audio::{AudioPlayer, PcmFeed, TrackHandle};
use diddy_core::media_stream::MediaStream;
use diddy_core::{MediaContent, MediaSourceRef};
use diddy_video::{FrameQueue, PlaybackClock, Readiness, VideoFile, VideoFrame, VideoStream};
use gpui::{App, Global, RenderImage, Task, Window};
use image::{Frame, RgbaImage};

use crate::audio::Audio;
use crate::audio_model::{at_fraction, decode_hint};
use crate::media_budget::{self, Key};
use crate::state::AppState;
use crate::video_model::{
    FRAME_TICK, Redraw, VideoFailure, decode_size, merged_size, ready_until, refreshed, sound_lost,
    sound_until, waits,
};
use crate::watchers::{self, Watched};

#[cfg(target_family = "wasm")]
#[path = "browser_video.rs"]
pub(crate) mod browser;

/// What the player of one video shows.
#[derive(Clone)]
pub enum VideoPlayback {
    /// Not started, or played to the end.
    Idle,
    /// Downloading and opening.
    Loading,
    Failed(VideoFailure),
    Active {
        position: Duration,
        duration: Duration,
        paused: bool,
        /// Waiting for the download to get ahead.
        waiting: bool,
        /// The frame on screen; `None` until the first one is decoded.
        frame: Option<Arc<RenderImage>>,
    },
}

struct Current {
    source: MediaSourceRef,
    /// The file as it downloads; dropping it stops the download.
    download: MediaStream,
    /// Up to which moment the bytes that have arrived can be played.
    readiness: Readiness,
    stream: VideoStream,
    duration: Duration,
    /// The sound track as it is decoded; it fails for a video without sound
    /// (or with one Diddy cannot decode), which then plays silently.
    feed: PcmFeed,
    /// The sound while it plays: its position is the clock.
    sound: Option<TrackHandle>,
    /// There is no audio output; the video plays without sound.
    no_output: bool,
    /// The clock without sound, kept in step with the sound while there is one.
    clock: PlaybackClock,
    paused: bool,
    /// A seek happened and its replacement frame has not been painted yet.
    pending_seek: bool,
    /// Waiting for the download, see [`waits`].
    waiting: bool,
    /// When play was clicked, to log how long the first frame took.
    requested: Instant,
    queue: FrameQueue,
    image: Option<Arc<RenderImage>>,
    /// Whether `image` has been painted, so it has to leave the window's atlas.
    painted: bool,
    /// The largest frame size asked for, in device pixels.
    size: (u32, u32),
}

#[derive(Default)]
struct VideoUi {
    #[cfg(target_family = "wasm")]
    browser: Option<browser::Player>,
    #[cfg(target_family = "wasm")]
    pending_video: Option<Task<()>>,
    current: Option<Current>,
    loading: Vec<MediaSourceRef>,
    failed: HashMap<MediaSourceRef, VideoFailure>,
    /// The sizes of the videos that were opened, for senders that do not say them.
    sizes: HashMap<MediaSourceRef, (u32, u32)>,
    muted: bool,
    /// A position bar being dragged: which video and where the pointer is.
    scrub: Option<(MediaSourceRef, f32)>,
    /// Painted frames that were replaced; the next paint takes them out of
    /// the window.
    stale: Vec<Arc<RenderImage>>,
    /// Where a paused video was that nobody showed any more: its decoder is
    /// gone, and it goes on from here.
    put_away: Option<(MediaSourceRef, Duration)>,
    /// Sizes the players of the current video were painted at since the
    /// last tick.
    wanted: Option<(u32, u32)>,
    ticking: bool,
    putting_away: Option<Task<()>>,
}

impl Global for VideoUi {}

/// Upper bound on remembered per-video failure messages.
const MAX_FAILED: usize = 64;
/// The same for the sizes of opened videos.
const MAX_SIZES: usize = 512;
/// Frames pulled from the decoder thread ahead of the clock.
const QUEUED: usize = 2;

impl VideoUi {
    fn active(&self, source: &MediaSourceRef) -> Option<&Current> {
        self.current.as_ref().filter(|c| &c.source == source)
    }

    fn retire(&mut self, image: Option<Arc<RenderImage>>, painted: bool) {
        if let Some(image) = image.filter(|_| painted) {
            self.stale.push(image);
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

/// Drops a paused (or finished) video player when the app is unwatched (tray or
/// idle), releasing its decoder, audio feed and last frame immediately.
pub(crate) fn release_paused(cx: &mut App) {
    #[cfg(target_family = "wasm")]
    browser::release(cx);
    if !cx.has_global::<VideoUi>() {
        return;
    }
    let stale = {
        let ui = cx.global_mut::<VideoUi>();
        let paused = ui.current.as_ref().is_some_and(|c| c.paused);
        if paused {
            if let Some(current) = &ui.current {
                ui.put_away = Some((current.source.clone(), current.position(Instant::now())));
            }
            ui.stop_current();
            ui.putting_away = None;
            ui.ticking = false;
        }
        std::mem::take(&mut ui.stale)
    };
    for image in stale {
        cx.drop_image(image, None);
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

    /// Stops or runs the clock and the sound after `paused` or `waiting`
    /// changed.
    fn apply_halt(&mut self, now: Instant) {
        if self.paused || self.waiting {
            self.clock.pause(now);
            if let Some(sound) = &self.sound {
                sound.pause();
            }
        } else {
            self.clock.resume(now);
            if let Some(sound) = &self.sound {
                sound.resume();
            }
        }
    }

    /// Up to where playing can go with what has downloaded and decoded.
    fn ready(&self) -> Option<Duration> {
        let progress = self.download.progress();
        let file = if progress.done {
            None
        } else {
            self.readiness.until(progress.received)
        };
        // Until the rest of the sound is decoded, playing can go as far as it is decoded from the
        // position on: where it is after a seek out of what is held, nothing.
        let sound = sound_until(self.no_output, self.feed.finished(), self.feed.duration());
        ready_until(file, sound)
    }
}

pub fn playback(source: &MediaSourceRef, cx: &mut App) -> VideoPlayback {
    #[cfg(target_family = "wasm")]
    if let Some(view) = browser::view(source, cx) {
        return view;
    }
    let ui = cx.default_global::<VideoUi>();
    if let Some(current) = ui.active(source) {
        return VideoPlayback::Active {
            position: current.position(Instant::now()),
            duration: current.duration,
            paused: current.paused,
            waiting: current.waiting,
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

/// The size of a video that was opened before.
pub fn learned_size(source: &MediaSourceRef, cx: &App) -> Option<(u32, u32)> {
    cx.try_global::<VideoUi>()?.sizes.get(source).copied()
}

fn learn_size(source: &MediaSourceRef, size: (u32, u32), cx: &mut App) {
    let sizes = &mut cx.default_global::<VideoUi>().sizes;
    if sizes.len() >= MAX_SIZES {
        sizes.clear();
    }
    sizes.insert(source.clone(), size);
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
        redraw(Redraw::All, cx);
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
    #[cfg(target_family = "wasm")]
    if browser::control(&media.source, "toggle", 0., cx) {
        return;
    }
    let ui = cx.default_global::<VideoUi>();
    let now = Instant::now();
    if let Some(current) = ui.current.as_mut().filter(|c| c.source == media.source) {
        current.paused = !current.paused;
        let resumed = !current.paused;
        current.apply_halt(now);
        if resumed {
            ensure_ticker(cx);
        } else {
            put_away_later(cx);
        }
        cx.refresh_windows();
        return;
    }
    if ui.loading.contains(&media.source) {
        return;
    }
    start(media, None, cx);
}

/// Stops `source` where it is, playing or still opening: what showed it is
/// gone.
pub fn pause(source: &MediaSourceRef, cx: &mut App) {
    #[cfg(target_family = "wasm")]
    if browser::control(source, "pause", 0., cx) {
        return;
    }
    let ui = cx.default_global::<VideoUi>();
    #[cfg(target_family = "wasm")]
    if ui.loading.contains(source) {
        ui.pending_video = None;
    }
    ui.loading.retain(|loading| loading != source);
    let Some(current) = ui
        .current
        .as_mut()
        .filter(|c| &c.source == source && !c.paused)
    else {
        return;
    };
    current.paused = true;
    current.apply_halt(Instant::now());
    put_away_later(cx);
    cx.refresh_windows();
}

/// How long a paused video that no view shows keeps its decoder, some 30 MB.
const KEEP_PAUSED: Duration = Duration::from_secs(60);

/// Puts the paused video away once nobody shows it any more. Starting it again
/// or pausing another one replaces the wait.
fn put_away_later(cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(KEEP_PAUSED).await;
            let done = cx.update(|cx| {
                let current = &cx.default_global::<VideoUi>().current;
                let Some(source) = current.as_ref().filter(|c| c.paused).map(|c| &c.source) else {
                    return true;
                };
                let key = Key::Video(source.clone());
                if media_budget::is_shown(&key, cx) {
                    return false;
                }
                let ui = cx.default_global::<VideoUi>();
                let position = ui.current.as_ref().map(|c| c.position(Instant::now()));
                if let (Key::Video(source), Some(position)) = (key, position) {
                    ui.put_away = Some((source, position));
                }
                ui.stop_current();
                // No player is painted that would take the last frame out.
                for image in std::mem::take(&mut ui.stale) {
                    cx.drop_image(image, None);
                }
                true
            });
            if done {
                break;
            }
        }
    });
    cx.default_global::<VideoUi>().putting_away = Some(task);
}

/// Jumps to `fraction` of the video, starting it if it is not playing.
pub fn seek(media: &MediaContent, fraction: f32, cx: &mut App) {
    #[cfg(target_family = "wasm")]
    if browser::control(&media.source, "seek", f64::from(fraction), cx) {
        return;
    }
    let ui = cx.default_global::<VideoUi>();
    let now = Instant::now();
    if let Some(current) = ui.current.as_mut().filter(|c| c.source == media.source) {
        let target = at_fraction(fraction, current.duration);
        current.stream.seek(target);
        current.pending_seek = true;
        current.queue.clear();
        current.clock.seek(target, now);
        let seeked = current
            .sound
            .as_ref()
            .is_some_and(|sound| sound.seek(target));
        if !seeked {
            // The sound had played to its end (or there is none): the next
            // tick starts it again where the picture is, if it reaches. The
            // decoder is to be there by then, if it is not.
            current.sound = None;
            current.feed.prepare(target);
        }
        ensure_ticker(cx);
        cx.refresh_windows();
        return;
    }
    if ui.loading.contains(&media.source) {
        return;
    }
    let duration = Duration::from_millis(media.duration_ms.unwrap_or(0));
    start(media, Some(at_fraction(fraction, duration)), cx);
}

pub fn toggle_mute(cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    ui.muted = !ui.muted;
    #[cfg(target_family = "wasm")]
    browser::mute(ui.muted);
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
    watchers::note(Watched::Video, window, cx);
    let ui = cx.default_global::<VideoUi>();
    #[cfg(target_family = "wasm")]
    if let Some(player) = ui
        .browser
        .as_mut()
        .filter(|player| &player.source == source)
    {
        player.size = decode_size(size);
        player.painted = player.frame.is_some();
    }
    for image in ui.stale.drain(..) {
        let _ = window.drop_image(image);
    }
    if let Some(current) = ui.current.as_mut().filter(|c| &c.source == source) {
        current.painted |= current.image.is_some();
        let size = decode_size(size);
        ui.wanted = Some(merged_size(ui.wanted, size));
    }
}

/// What opening a video brings: the decoder thread, the sound being
/// decoded and how far the download can play.
struct Opened {
    stream: VideoStream,
    feed: PcmFeed,
    readiness: Readiness,
}

/// Opens the video that `download` brings, waiting for its header. Runs on
/// a thread of its own: reading may wait for the network.
fn open(
    download: &MediaStream,
    start: Duration,
    size: (u32, u32),
    hint: &str,
) -> anyhow::Result<Opened> {
    // Servers may send a file without its length; the header says how
    // far playing reads.
    let length = download.length();
    let (file, end) = VideoFile::open_stream_with_end(download.reader(), length)?;
    let readiness = file.readiness();
    let stream = VideoStream::start(file, start, size)?;
    let feed = PcmFeed::decode(download.reader(), Some(end), hint);
    if !start.is_zero() {
        // The sound is decoded from where the video starts, not from its start.
        feed.prepare(start);
    }
    Ok(Opened {
        stream,
        feed,
        readiness,
    })
}

/// Downloads, opens and starts the video at `start`.
fn start(media: &MediaContent, seek: Option<Duration>, cx: &mut App) {
    let resume = crate::media_model::take_resume(
        &mut cx.default_global::<VideoUi>().put_away,
        &media.source,
        seek.is_some(),
    );
    let start = seek.or(resume).unwrap_or_default();
    #[cfg(target_family = "wasm")]
    if cfg!(target_family = "wasm") {
        return browser::start(media, start, cx);
    }
    let source = media.source.clone();
    let download = AppState::global(cx)
        .read(cx)
        .core()
        .stream_media(&source, media.size);
    let requested = Instant::now();
    let ui = cx.default_global::<VideoUi>();
    ui.failed.remove(&source);
    let size = ui
        .current
        .as_ref()
        .map(|c| c.size)
        .or(ui.wanted)
        .unwrap_or(decode_size((800., 720.)));
    let download = match download {
        Ok(download) => download,
        Err(error) => {
            tracing::warn!("playing a video failed: {error:#}");
            if ui.failed.len() >= MAX_FAILED {
                ui.failed.clear();
            }
            ui.failed.insert(source, VideoFailure::new(&error, None));
            cx.refresh_windows();
            return;
        }
    };
    ui.loading.push(source.clone());
    cx.refresh_windows();
    let hint = decode_hint(&media.filename, media.mimetype.as_deref());
    let (sender, opened) = async_channel::bounded(1);
    let reading = download.clone();
    let spawned = std::thread::Builder::new()
        .name("diddy-video-open".into())
        .spawn(move || {
            let _ = sender.try_send(open(&reading, start, size, &hint));
        });
    cx.spawn(async move |cx| {
        let opened = match spawned {
            Ok(_) => opened
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("opening the video stopped"))),
            Err(error) => Err(error.into()),
        };
        cx.update(|cx| {
            let ui = cx.default_global::<VideoUi>();
            // Paused while it was opening, see `pause`.
            if !ui.loading.contains(&source) {
                return;
            }
            ui.loading.retain(|loading| *loading != source);
            match opened {
                Ok(opened) => play(source, download, opened, start, size, requested, cx),
                Err(error) => {
                    tracing::warn!("playing a video failed: {error:#}");
                    let failure = VideoFailure::new(&error, download.progress().error);
                    if ui.failed.len() >= MAX_FAILED {
                        ui.failed.clear();
                    }
                    ui.failed.insert(source, failure);
                    cx.refresh_windows();
                }
            }
        });
    })
    .detach();
}

fn play(
    source: MediaSourceRef,
    download: MediaStream,
    opened: Opened,
    start: Duration,
    size: (u32, u32),
    requested: Instant,
    cx: &mut App,
) {
    tracing::debug!(ms = requested.elapsed().as_millis(), "video opened");
    let info = opened.stream.info();
    learn_size(&source, (info.width, info.height), cx);
    let ui = cx.default_global::<VideoUi>();
    ui.stop_current();
    let Opened {
        stream,
        feed,
        readiness,
    } = opened;
    ui.current = Some(Current {
        source,
        download,
        readiness,
        duration: stream.info().duration,
        stream,
        feed,
        sound: None,
        no_output: false,
        // Runs once enough has downloaded, see `step`.
        clock: PlaybackClock::paused_at(start),
        paused: false,
        pending_seek: false,
        waiting: true,
        requested,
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

/// Redraws the views that show what changed of the video that plays.
fn redraw(what: Redraw, cx: &mut App) {
    if what == Redraw::Nothing {
        return;
    }
    watchers::redraw(Watched::Video, cx);
    if what == Redraw::All {
        watchers::redraw(Watched::VideoState, cx);
    }
}

/// One step of the current video: follows the download, the sound or the
/// clock, takes the frame that is due and notices the end. Returns what
/// changed on screen (a new frame; the first one, waiting started or stopped
/// or the video stopped) and whether it still plays.
fn step(ui: &mut VideoUi, player: Option<&AudioPlayer>, now: Instant) -> (Redraw, bool) {
    let wanted = ui.wanted.take();
    let muted = ui.muted;
    let Some(current) = ui.current.as_mut() else {
        return (Redraw::Nothing, false);
    };
    if let Some(size) = wanted
        && size != current.size
    {
        current.size = size;
        current.stream.set_max_size(size);
    }
    if let Some(error) = current.download.progress().error {
        // The network went away or the file was changed on the server.
        let source = current.source.clone();
        ui.stop_current();
        ui.failed.insert(source, VideoFailure::Other(error));
        return (Redraw::All, false);
    }
    // The sound sets the pace while it plays; the clock carries on after it
    // ends (a shorter sound track) or when there is no audio output.
    let mut lost = false;
    if let Some(sound) = &current.sound {
        if sound.unavailable() {
            current.sound = None;
            current.no_output = true;
        } else if sound.finished() {
            // The decoded sound reaches as far as the position if the sound ended there.
            lost = sound_lost(current.clock.position(now), current.feed.duration());
            current.sound = None;
        } else if !sound.starting() {
            current.clock.seek(sound.position(), now);
        }
    }
    if lost {
        // Another track (a voice message) took the speakers.
        ui.stop_current();
        return (Redraw::All, false);
    }
    current.no_output |= player.is_none();
    let position = current.position(now);
    current.stream.set_playing(position);
    let waiting = waits(current.waiting, position, current.ready(), current.duration);
    let mut changed = Redraw::Nothing;
    if waiting != current.waiting {
        changed = Redraw::All;
        current.waiting = waiting;
        current.apply_halt(now);
    }
    // The sound joins in once some of it is decoded, and again after a
    // seek past its end or out of what is held, as long as it reaches the
    // position: either the rest of it is still to be decoded from there, or
    // it is decoded and goes on beyond.
    let sound_reaches = !current.feed.finished() || position < current.feed.duration();
    if current.sound.is_none()
        && !current.no_output
        && sound_reaches
        && current.feed.format().is_some()
        && let Some(player) = player
    {
        let handle = player.play_feed(current.feed.clone(), position, 1.0);
        handle.set_volume(if muted { 0. } else { 1. });
        if current.paused || current.waiting {
            handle.pause();
        }
        current.sound = Some(handle);
    }
    while current.queue.len() < QUEUED {
        match current.stream.try_frame() {
            Some(frame) => current.queue.push(frame),
            None => break,
        }
    }
    let mut retired = None;
    if let Some(frame) = current.queue.take_due(position)
        && let Some(image) = to_image(frame)
    {
        let old = current.image.replace(image);
        changed = changed.max(Redraw::Frame);
        if old.is_none() {
            // What shows the video has to make room for its picture.
            changed = Redraw::All;
            tracing::debug!(
                ms = current.requested.elapsed().as_millis(),
                "first frame of a video"
            );
        }
        retired = Some((old, std::mem::replace(&mut current.painted, false)));
        current.pending_seek = false;
    }
    if current.stream.decoded_all() && current.queue.is_empty() {
        current.pending_seek = false;
    }
    let ended =
        current.stream.decoded_all() && current.queue.is_empty() && position >= current.duration;
    if let Some((old, painted)) = retired {
        ui.retire(old, painted);
    }
    if ended {
        ui.stop_current();
        return (Redraw::All, false);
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
                let player = cx.try_global::<Audio>().map(|audio| audio.player.clone());
                let ui = cx.default_global::<VideoUi>();
                let now = Instant::now();
                let (changed, playing) = step(ui, player.as_ref(), now);
                let paused_idle = playing
                    && changed == Redraw::Nothing
                    && ui
                        .current
                        .as_ref()
                        // Until the file is checked, its hash may still
                        // turn out wrong.
                        .is_some_and(|c| {
                            c.paused
                                && !c.pending_seek
                                && c.image.is_some()
                                && c.download.progress().done
                        });
                let keep = playing && !paused_idle;
                if !keep {
                    ui.ticking = false;
                }
                // A new frame, or now and then the position of a video
                // whose picture stands still.
                let running = ui.current.as_ref().is_some_and(|c| !c.paused && !c.waiting);
                // The last frame may never be painted again (end of video,
                // or the user switched rooms). Release it on this tick.
                for image in std::mem::take(&mut ui.stale) {
                    cx.drop_image(image, None);
                }
                let what = refreshed(changed, running, now - last_refresh);
                if what == Redraw::All {
                    last_refresh = now;
                }
                redraw(what, cx);
                keep
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

#[cfg(target_family = "wasm")]
pub(crate) fn stop_browser_video(cx: &mut App) {
    if cx.has_global::<VideoUi>() {
        let ui = cx.global_mut::<VideoUi>();
        ui.pending_video = None;
        ui.loading.clear();
        browser::retire(ui);
        ui.put_away = None;
    }
}
