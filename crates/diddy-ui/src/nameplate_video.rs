//! Video nameplates (#750): short muted loops behind rows.
//!
//! Every video has one decoder for all rows that show it, on the thread of
//! `diddy-video` that the profile and message players use too (H.264 in MP4
//! or MOV, OpenH264 built from source on Linux, macOS and Windows: no
//! second decoder, no new native dependency). Frames are taken from it by
//! one timer for all videos and handed to the rows as `RenderImage`s, which
//! `positioned_image` paints with the row's corners.
//!
//! The budget lives in [`crate::nameplate_video_model`]: a few videos
//! decode at once, only those a row painted on screen a moment ago, and a
//! few more stay open paused. A row whose video does not play (loading,
//! failed, over budget, reduced motion, app in the background) shows the
//! poster picture.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use web_time::{Duration, Instant};

use anyhow::{Result, bail};
use diddy_core::MediaSourceRef;
use diddy_core::media_stream::MediaStream;
use diddy_video::{FrameQueue, PlaybackClock, VideoFile, VideoStream};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ElementId, EntityId, Global, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Position, RenderImage, Style, Window, px, relative, size,
};

use crate::nameplate_video_model::{
    Candidate, FRAME_INTERVAL, MAX_FRAME, MAX_OPEN, MAX_RUNNING, motion_allowed, next_tick,
    on_screen, pick_running, recheck_due, retry_due, shows_video, to_close, too_big, unaffordable,
};
use crate::state::AppState;
use crate::video_player::to_image;

/// Frames pulled from the decoder thread ahead of the clock.
const QUEUED: usize = 2;
/// How long opening a video may wait for its download.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);

struct Player {
    stream: VideoStream,
    queue: FrameQueue,
    clock: PlaybackClock,
    duration: Duration,
    running: bool,
    /// Dropping it stops the download.
    _download: MediaStream,
}

enum Phase {
    Opening,
    Ready(Box<Player>),
    /// Not played (another codec, too big, no network); since when.
    Failed(Instant),
}

struct Entry {
    phase: Phase,
    opened: Instant,
    /// When a row last painted the video on screen.
    seen: Instant,
    /// The views whose rows painted it, and when.
    views: HashMap<EntityId, Instant>,
    /// When those views were last asked to paint.
    asked: Instant,
    /// The frame to show.
    frame: Option<Arc<RenderImage>>,
    /// It has a decoder: its rows draw the frame, not the poster.
    playing: bool,
}

#[derive(Default)]
struct Nameplates {
    entries: HashMap<String, Entry>,
    /// Frames that were replaced or closed; GPUI's atlas lets go of them on
    /// the next tick, once no paint uses them any more.
    stale: Vec<Arc<RenderImage>>,
    ticking: bool,
}

impl Global for Nameplates {}

impl Nameplates {
    fn close(&mut self, mxc: &str) {
        if let Some(entry) = self.entries.remove(mxc) {
            self.stale.extend(entry.frame);
        }
    }

    fn open_count(&self) -> usize {
        self.entries.values().filter(|e| !e.failed()).count()
    }
}

impl Entry {
    fn new(now: Instant) -> Self {
        Self {
            phase: Phase::Opening,
            opened: now,
            seen: now,
            views: HashMap::new(),
            asked: now,
            frame: None,
            playing: false,
        }
    }

    fn failed(&self) -> bool {
        matches!(self.phase, Phase::Failed(_))
    }
}

impl Player {
    fn set_running(&mut self, run: bool, now: Instant) {
        if run {
            self.clock.resume(now);
        } else {
            self.clock.pause(now);
        }
        self.running = run;
    }

    /// The frame that is due now, if there is a new one. Starts over at the
    /// end.
    fn advance(&mut self, now: Instant) -> Option<Arc<RenderImage>> {
        let position = self.clock.position(now);
        while self.queue.len() < QUEUED {
            match self.stream.try_frame() {
                Some(frame) => self.queue.push(frame),
                None => break,
            }
        }
        let due = self.queue.take_due(position).and_then(to_image);
        if position >= self.duration && self.stream.decoded_all() && self.queue.is_empty() {
            self.clock.seek(Duration::ZERO, now);
            self.stream.seek(Duration::ZERO);
        }
        due
    }
}

/// The frame of the video `mxc` to draw instead of the poster, if it plays
/// now. Called while building a row: it starts opening the video the first
/// time a row asks, and never more than [`MAX_OPEN`] at once.
pub fn frame(mxc: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    let motion = motion_allowed(cx.reduce_motion(), cx.active_window().is_some());
    let now = Instant::now();
    let ui = cx.default_global::<Nameplates>();
    let retry = matches!(
        ui.entries.get(mxc).map(|entry| &entry.phase),
        Some(Phase::Failed(at)) if retry_due(now - *at)
    );
    if retry {
        ui.entries.remove(mxc);
    }
    if let Some(entry) = ui.entries.get(mxc) {
        return entry
            .frame
            .clone()
            .filter(|_| shows_video(entry.playing, true, motion));
    }
    // A new video: make room by closing those nobody looks at.
    let open: Vec<(String, Duration)> = ui
        .entries
        .iter()
        .filter(|(_, entry)| !entry.failed())
        .map(|(key, entry)| (key.clone(), now - entry.seen))
        .collect();
    let seen: Vec<Duration> = open.iter().map(|(_, seen)| *seen).collect();
    for ix in to_close(&seen, MAX_OPEN - 1) {
        ui.close(&open[ix].0);
    }
    if ui.open_count() >= MAX_OPEN {
        return None;
    }
    ui.entries.insert(mxc.to_owned(), Entry::new(now));
    start(mxc, cx);
    None
}

/// Marks the video `mxc` as painted on screen by the view `view`.
fn saw(mxc: &str, view: EntityId, cx: &mut App) {
    let now = Instant::now();
    let ui = cx.default_global::<Nameplates>();
    let Some(entry) = ui.entries.get_mut(mxc).filter(|entry| !entry.failed()) else {
        return;
    };
    entry.seen = now;
    entry.views.insert(view, now);
    ensure_ticker(cx);
}

fn fail(mxc: &str, error: &anyhow::Error, cx: &mut App) {
    // Most failures are a codec Diddy cannot play (WebM): not worth a warning.
    tracing::debug!("a video nameplate does not play: {error:#}");
    if let Some(entry) = cx.default_global::<Nameplates>().entries.get_mut(mxc) {
        entry.phase = Phase::Failed(Instant::now());
    }
}

/// Reads the download's length (a nameplate is never worth a big file) and
/// opens the file once its header has arrived. Runs on a thread of its own:
/// reading waits for the network.
fn open(download: &MediaStream) -> Result<(VideoStream, Duration)> {
    let started = Instant::now();
    let total = loop {
        let progress = download.progress();
        if let Some(error) = progress.error {
            bail!(error);
        }
        if let Some(why) = too_big(progress.total.unwrap_or(progress.received)) {
            bail!(why);
        }
        if let Some(total) = progress.total {
            break total;
        }
        if started.elapsed() > OPEN_TIMEOUT {
            bail!("the download took too long");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let file = VideoFile::open_stream(download.reader(), Some(total))?;
    let info = file.info();
    if let Some(why) = unaffordable(info.width, info.height, info.duration) {
        bail!(why);
    }
    let stream = VideoStream::start_sampled(file, Duration::ZERO, MAX_FRAME, FRAME_INTERVAL)?;
    Ok((stream, info.duration))
}

/// Downloads and opens the video of an entry that was just added.
fn start(mxc: &str, cx: &mut App) {
    let source = MediaSourceRef::Plain(mxc.to_owned());
    let download = match AppState::global(cx)
        .read(cx)
        .core()
        .stream_media(&source, None)
    {
        Ok(download) => download,
        Err(error) => {
            fail(mxc, &error, cx);
            return;
        }
    };
    let (sender, opened) = async_channel::bounded(1);
    let reading = download.clone();
    let spawned = std::thread::Builder::new()
        .name("diddy-nameplate-open".into())
        .spawn(move || {
            let _ = sender.try_send(open(&reading));
        });
    let mxc = mxc.to_owned();
    cx.spawn(async move |cx| {
        let result = match spawned {
            Ok(_) => opened
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("opening the video stopped"))),
            Err(error) => Err(error.into()),
        };
        cx.update(|cx| {
            let ui = cx.default_global::<Nameplates>();
            // Closed meanwhile, or opened by a newer request.
            let Some(entry) = ui
                .entries
                .get_mut(&mxc)
                .filter(|entry| matches!(entry.phase, Phase::Opening))
            else {
                return;
            };
            match result {
                Ok((stream, duration)) => {
                    entry.phase = Phase::Ready(Box::new(Player {
                        stream,
                        queue: FrameQueue::default(),
                        clock: PlaybackClock::paused_at(Duration::ZERO),
                        duration,
                        running: false,
                        _download: download,
                    }));
                    ensure_ticker(cx);
                }
                Err(error) => fail(&mxc, &error, cx),
            }
        });
    })
    .detach();
}

/// Closes every open nameplate video decoder and frees its frame (e.g. when
/// the window is hidden or closed to the tray). Rows reopen them on demand once
/// visible again.
pub(crate) fn release(cx: &mut App) {
    if !cx.has_global::<Nameplates>() {
        return;
    }
    let stale = {
        let ui = cx.global_mut::<Nameplates>();
        let mut stale = std::mem::take(&mut ui.stale);
        for (_, entry) in ui.entries.drain() {
            stale.extend(entry.frame);
        }
        ui.ticking = false;
        stale
    };
    for image in stale {
        cx.drop_image(image, None);
    }
}

/// One look at all videos: lets go of those nobody looks at, gives the
/// decoders to those on screen, takes the frames that are due and asks the
/// views of the rows to paint. Returns when to look again, `None` once
/// there is nothing left to look at.
fn step(cx: &mut App) -> Option<Duration> {
    let stale = std::mem::take(&mut cx.default_global::<Nameplates>().stale);
    for image in stale {
        cx.drop_image(image, None);
    }
    let motion = motion_allowed(cx.reduce_motion(), cx.active_window().is_some());
    let now = Instant::now();
    let ui = cx.default_global::<Nameplates>();
    // Prune expired failure markers so broken video nameplates do not accumulate
    // indefinitely across long sessions.
    ui.entries
        .retain(|_, entry| !matches!(entry.phase, Phase::Failed(at) if retry_due(now - at)));

    let open: Vec<(String, Duration)> = ui
        .entries
        .iter()
        .filter(|(_, entry)| !entry.failed())
        .map(|(key, entry)| (key.clone(), now - entry.seen))
        .collect();
    let seen: Vec<Duration> = open.iter().map(|(_, seen)| *seen).collect();
    for ix in to_close(&seen, MAX_OPEN) {
        ui.close(&open[ix].0);
    }

    let ready: Vec<(String, Candidate)> = ui
        .entries
        .iter()
        .filter_map(|(key, entry)| match &entry.phase {
            Phase::Ready(player) => Some((
                key.clone(),
                Candidate {
                    seen_ago: now - entry.seen,
                    running: player.running,
                    age: now - entry.opened,
                },
            )),
            _ => None,
        })
        .collect();
    let candidates: Vec<Candidate> = ready.iter().map(|(_, candidate)| *candidate).collect();
    let picked = if motion {
        pick_running(&candidates, MAX_RUNNING)
    } else {
        Vec::new()
    };

    let mut wake: HashSet<EntityId> = HashSet::new();
    let mut replaced = Vec::new();
    for (ix, (key, _)) in ready.iter().enumerate() {
        let Some(entry) = ui.entries.get_mut(key) else {
            continue;
        };
        let Phase::Ready(player) = &mut entry.phase else {
            continue;
        };
        let run = picked.contains(&ix);
        if run != player.running {
            player.set_running(run, now);
        }
        let visible = on_screen(now - entry.seen);
        let mut changed = false;
        if motion && visible && entry.playing != run {
            entry.playing = run;
            changed = true;
        }
        if run && let Some(image) = player.advance(now) {
            replaced.extend(entry.frame.replace(image));
            changed = true;
        }
        entry.views.retain(|_, at| on_screen(now - *at));
        if visible && (changed || recheck_due(now - entry.asked)) {
            entry.asked = now;
            wake.extend(entry.views.keys().copied());
        }
    }
    ui.stale.extend(replaced);
    let any_running = ui.entries.values().any(|entry| match &entry.phase {
        Phase::Ready(player) => player.running,
        _ => false,
    });
    let alive = ui.open_count() > 0;
    if !alive {
        ui.ticking = false;
        let stale = std::mem::take(&mut ui.stale);
        for image in stale {
            cx.drop_image(image, None);
        }
    }
    for view in wake {
        cx.notify(view);
    }
    alive.then(|| next_tick(any_running))
}

/// Keeps looking at the videos while any is open.
fn ensure_ticker(cx: &mut App) {
    if std::mem::replace(&mut cx.default_global::<Nameplates>().ticking, true) {
        return;
    }
    cx.spawn(async move |cx| {
        let mut delay = next_tick(false);
        loop {
            cx.background_executor().timer(delay).await;
            match cx.update(step) {
                Some(next) => delay = next,
                None => break,
            }
        }
    })
    .detach();
}

/// An element that draws nothing but tells the video of `mxc` that a row of
/// the current view is on screen. Put it in the row's backdrop, which it
/// fills like `.absolute().inset_0()`.
pub fn watch(mxc: &str) -> AnyElement {
    Watch {
        mxc: mxc.to_owned(),
    }
    .into_any_element()
}

struct Watch {
    mxc: String,
}

impl Element for Watch {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        style.size = size(relative(1.).into(), relative(1.).into());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // A row of a list that scrolled away is still laid out, but its
        // box lies outside what the window shows.
        if !bounds.is_empty() && bounds.intersects(&window.content_mask().bounds) {
            saw(&self.mxc, window.current_view(), cx);
        }
    }
}
