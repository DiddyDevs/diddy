//! Moving pictures (GIF, animated WebP and PNG) in timelines, avatars and
//! nameplates, decoded frame by frame while they play: see
//! [`crate::film_model`].
//!
//! One thread, the projector, holds the files and decodes (in a browser it is
//! done in place); the view that
//! shows a picture is asked to render again only when the frame shown is
//! over. Like GPUI, a picture stands still while no window of the app is
//! active or the system asks for reduced motion.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use web_time::{Duration, Instant};

use async_channel::{Sender, bounded};
use diddy_core::image_limits::{self, Measure};
use diddy_core::{FetchFormat, MediaSourceRef};
use gpui::{App, EntityId, Global, ImageFormat, RenderImage};
use image::codecs::png::PngDecoder;
use image::{AnimationDecoder as _, Frame, ImageDecoder as _};

use crate::film_model::{Film, plays};
use crate::images::sniff_format;
use crate::media_budget::{self, Key, Source};
use crate::state::AppState;
use crate::waiting::{self, Waiting};

/// Which moving picture.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Reel {
    /// A picture of a message or a decoration.
    Media(Source),
    /// The file as the viewer plays it, at its own size.
    Viewer(MediaSourceRef),
    /// An avatar of this many pixels, cropped and scaled by the server.
    Avatar(String, u32),
}

/// What [`moving`] has for a picture.
pub enum Moving {
    Loading,
    /// The frame to show now. A still picture has just the one.
    Ready(Arc<RenderImage>),
    /// No picture we can read.
    Failed,
}

enum Entry {
    Loading,
    Ready {
        film: Film<Arc<RenderImage>>,
        /// `None` for a still picture.
        projector: Option<Projector>,
    },
    Failed,
}

struct Films {
    entries: HashMap<Reel, Entry>,
    /// The next render each view asked for, so it is asked for once.
    wakes: HashMap<EntityId, Instant>,
    /// The views to redraw once a picture or a late frame is decoded.
    waiting: Waiting<Reel>,
    started: Instant,
}

impl Default for Films {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            wakes: HashMap::new(),
            waiting: Waiting::default(),
            started: Instant::now(),
        }
    }
}

impl Films {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl Global for Films {}

/// The frame of the moving picture `reel` to show now, its frames at most
/// `side` pixels long; loads it on first use. `view` is redrawn once it is
/// there and when the frame is over.
pub fn moving(reel: &Reel, side: u32, view: Option<EntityId>, cx: &mut App) -> Moving {
    media_budget::draw(&Key::Film(reel.clone()), view, cx);
    let playing = plays(cx.reduce_motion(), cx.active_window().is_some());
    let films = cx.default_global::<Films>();
    let now = films.now_ms();
    match films.entries.get_mut(reel) {
        Some(Entry::Ready { film, projector }) => {
            let (Some(projector), true) = (projector, playing) else {
                return Moving::Ready(film.shown().clone());
            };
            let turn = film.play(now);
            let shown = film.shown().clone();
            if turn.ask {
                let (id, next) = (projector.id, projector.next());
                ask(reel.clone(), id, next, cx);
            }
            if turn.over.is_some() {
                media_budget::turned(&Key::Film(reel.clone()), &shown, cx);
            }
            match (turn.wake_ms, view) {
                (Some(wait), Some(view)) => wake_view(view, Duration::from_millis(wait), cx),
                (None, Some(_)) => {
                    let films = cx.default_global::<Films>();
                    films.waiting.wait(reel.clone(), view);
                }
                (_, None) => {}
            }
            return Moving::Ready(shown);
        }
        Some(Entry::Loading) => {
            films.waiting.wait(reel.clone(), view);
            return Moving::Loading;
        }
        Some(Entry::Failed) => return Moving::Failed,
        None => {}
    }
    films.entries.insert(reel.clone(), Entry::Loading);
    films.waiting.wait(reel.clone(), view);
    load(reel.clone(), side, view, cx);
    Moving::Loading
}

/// Whether `reel` cannot be read, without loading it.
pub fn failed(reel: &Reel, cx: &mut App) -> bool {
    matches!(
        cx.default_global::<Films>().entries.get(reel),
        Some(Entry::Failed)
    )
}

fn load(reel: Reel, side: u32, view: Option<EntityId>, cx: &mut App) {
    let core = AppState::global(cx).read(cx).core();
    let request = match &reel {
        Reel::Media((source, format)) => core.fetch_media_source(source.clone(), *format),
        Reel::Viewer(source) => core.fetch_media_source(source.clone(), FetchFormat::File),
        Reel::Avatar(uri, pixels) => core.fetch_animated_thumbnail(uri.clone(), *pixels, *pixels),
    };
    cx.spawn(async move |cx| {
        let result = request.await;
        let decoder = crate::media_decoder::Decoder::acquire().await;
        let key = Key::Film(reel.clone());
        if cx.update(|cx| {
            if !media_budget::scrolled_past(&key, view, cx) {
                return false;
            }
            let films = cx.default_global::<Films>();
            films.entries.remove(&reel);
            films.waiting.arrived(&reel);
            true
        }) {
            return;
        }
        let first = match (result, decoder) {
            (Ok(bytes), Some(worker)) => worker.run(move || first_frame(bytes, side)).await,
            (Ok(_), None) => None,
            (Err(err), _) => {
                tracing::debug!("loading a moving picture failed: {err:#}");
                None
            }
        };
        cx.update(|cx| {
            let films = cx.default_global::<Films>();
            let redraw = films.waiting.arrived(&reel);
            let now = films.now_ms();
            match first {
                Some(First {
                    frame,
                    moves,
                    extra,
                }) => {
                    let delay = delay_ms(&frame);
                    let image = Arc::new(RenderImage::new(vec![frame]));
                    let entry = Entry::Ready {
                        film: Film::new(image.clone(), delay, now),
                        projector: moves.map(Projector::load),
                    };
                    films.entries.insert(reel, entry);
                    media_budget::ready(key, vec![image], extra, cx);
                }
                None => {
                    films.entries.insert(reel, Entry::Failed);
                }
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
}

/// Takes the next frame of `reel` when the projector has it, for the film `id`.
fn ask(reel: Reel, id: u64, next: async_channel::Receiver<Frame>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let Ok(frame) = next.recv().await else {
            // Evicted meanwhile, or nothing more can be read: it stands still.
            return;
        };
        let delay = delay_ms(&frame);
        let image = Arc::new(RenderImage::new(vec![frame]));
        cx.update(|cx| {
            let films = cx.default_global::<Films>();
            let now = films.now_ms();
            let Some(Entry::Ready { film, projector }) = films.entries.get_mut(&reel) else {
                return;
            };
            // Loaded again since: that film has asked for its own.
            if projector
                .as_ref()
                .is_none_or(|projector| projector.id != id)
            {
                return;
            }
            if film.arrived(image, delay, now) {
                let redraw = films.waiting.arrived(&reel);
                waiting::redraw(redraw, cx);
            }
        });
    })
    .detach();
}

pub(crate) fn evict(reel: &Reel, cx: &mut App) {
    cx.default_global::<Films>().entries.remove(reel);
}

/// Renders `view` again after `wait`, once for all its moving pictures: a
/// sooner request replaces a later one that is still pending.
fn wake_view(view: EntityId, wait: Duration, cx: &mut App) {
    let deadline = Instant::now() + wait;
    let wakes = &mut cx.default_global::<Films>().wakes;
    if wakes.get(&view).is_some_and(|pending| *pending <= deadline) {
        return;
    }
    wakes.insert(view, deadline);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            let wakes = &mut cx.default_global::<Films>().wakes;
            // A sooner wake replaced this one and renders instead.
            if wakes.get(&view) != Some(&deadline) {
                return;
            }
            wakes.remove(&view);
            // Like GPUI: no motion while the app is in the background. Its
            // windows render again when one becomes active.
            if cx.active_window().is_some() {
                cx.notify(view);
            }
        });
    })
    .detach();
}

fn delay_ms(frame: &Frame) -> u32 {
    let (numer, denom) = frame.delay().numer_denom_ms();
    numer.checked_div(denom).unwrap_or(0)
}

/// The file of a moving picture, shared with the core's cache.
#[derive(Clone)]
struct File(Arc<Vec<u8>>);

impl AsRef<[u8]> for File {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// A picture as it is first shown.
struct First {
    frame: Frame,
    /// What to play if it moves.
    moves: Option<Playable>,
    /// The bytes kept besides the frame.
    extra: usize,
}

struct Playable {
    file: File,
    fitted: Option<(u32, u32)>,
    /// All frames stay decoded after the first round.
    kept: bool,
}

/// A film whose frames take no more than this is decoded once: a small avatar
/// costs more to decode over and over than to keep.
const KEPT_FILM_BYTES: usize = 1024 * 1024;

/// The biggest canvas that is played whatever its number of frames: every
/// frame of a bigger one takes longer to decode than it is shown.
const MAX_CANVAS_BYTES: u64 = 1280 * 1280 * 4;

/// Measured from the headers before decoding, so a picture that claims huge
/// frames is shown still instead.
fn playable(measure: &Measure) -> bool {
    let canvas = measure.decoded_bytes() / measure.frames.max(1);
    measure.frames > 1
        && (canvas <= MAX_CANVAS_BYTES || measure.fits(crate::apng::MAX_FRAME_BYTES as u64))
}

fn first_frame(bytes: Arc<Vec<u8>>, side: u32) -> Option<First> {
    let file = File(bytes);
    if let Some(measure) = image_limits::measure(&file.0).filter(playable) {
        // Scaling a frame takes longer than decoding it, twenty times a second:
        // only for one that is far bigger than it is drawn.
        let own = (measure.width, measure.height);
        let fitted = fitted_side(own, side).filter(|_| own.0.max(own.1) > side.saturating_mul(2));
        if let Some(frame) = first_of(&file, fitted) {
            // The file, the decoder's canvas and the frame after the one shown.
            let canvas = measure.decoded_bytes() / measure.frames.max(1);
            let shown = frame.buffer().len();
            let all = shown.saturating_mul(usize::try_from(measure.frames).unwrap_or(usize::MAX));
            let kept = all <= KEPT_FILM_BYTES;
            let extra = file.0.len() + if kept { all } else { canvas as usize + shown };
            return Some(First {
                frame,
                moves: Some(Playable { file, fitted, kept }),
                extra,
            });
        }
    }
    crate::preview_shrink::decode(&file.0, side).map(|frame| First {
        frame,
        moves: None,
        extra: 0,
    })
}

fn first_of(file: &File, fitted: Option<(u32, u32)>) -> Option<Frame> {
    let frame = frames_of(file.clone())?.next()?.ok()?;
    Some(painted(frame, fitted))
}

/// The size of `size` with its longer side at most `side`; `None` if it is.
fn fitted_side(size: (u32, u32), side: u32) -> Option<(u32, u32)> {
    let longer = size.0.max(size.1);
    if longer <= side {
        return None;
    }
    let scaled = |of: u32| ((u64::from(of) * u64::from(side) / u64::from(longer)) as u32).max(1);
    Some((scaled(size.0), scaled(size.1)))
}

/// Decodes the frames of one file, one after the other, over and over.
struct Reader {
    file: File,
    fitted: Option<(u32, u32)>,
    frames: image::Frames<'static>,
    /// Frames of this round.
    read: usize,
    /// The frames of the first round, if they are kept, and which is next.
    round: Option<Vec<Frame>>,
    replaying: Option<usize>,
}

impl Reader {
    fn open(film: &Playable) -> Option<Self> {
        let frames = frames_of(film.file.clone())?;
        Some(Self {
            file: film.file.clone(),
            fitted: film.fitted,
            frames,
            read: 0,
            round: film.kept.then(Vec::new),
            replaying: None,
        })
    }

    fn next(&mut self) -> Option<Frame> {
        loop {
            if let (Some(round), Some(at)) = (&self.round, &mut self.replaying) {
                let frame = round.get(*at)?.clone();
                *at = (*at + 1) % round.len();
                return Some(frame);
            }
            if let Some(Ok(frame)) = self.frames.next() {
                self.read += 1;
                let frame = painted(frame, self.fitted);
                if let Some(round) = &mut self.round {
                    round.push(frame.clone());
                }
                return Some(frame);
            }
            // The end, or a broken rest. One without frames would never end.
            if self.read == 0 {
                return None;
            }
            if self.round.is_some() {
                // The decoder is done.
                self.frames = image::Frames::new(Box::new(std::iter::empty()));
                self.replaying = Some(0);
                continue;
            }
            self.frames = frames_of(self.file.clone())?;
            self.read = 0;
        }
    }
}

enum Job {
    Load(u64, Playable),
    Next(u64, Sender<Frame>),
    Unload(u64),
}

/// One film on the projector's thread, unloaded when dropped.
struct Projector {
    id: u64,
}

impl Projector {
    fn load(film: Playable) -> Self {
        static IDS: AtomicU64 = AtomicU64::new(0);
        let projector = Self {
            id: IDS.fetch_add(1, Ordering::Relaxed),
        };
        send(Job::Load(projector.id, film));
        projector
    }

    fn next(&self) -> async_channel::Receiver<Frame> {
        let (reply, frame) = bounded(1);
        send(Job::Next(self.id, reply));
        frame
    }
}

/// To the thread that shows all films.
#[cfg(not(target_family = "wasm"))]
fn send(job: Job) {
    static JOBS: std::sync::LazyLock<Sender<Job>> = std::sync::LazyLock::new(|| {
        let (jobs, queue) = async_channel::unbounded::<Job>();
        let thread = std::thread::Builder::new()
            .name("diddy-films".into())
            .spawn(move || {
                let mut booth = Booth::default();
                while let Ok(job) = queue.recv_blocking() {
                    booth.work(job);
                }
            });
        if let Err(err) = thread {
            tracing::warn!(%err, "moving pictures stand still");
        }
        jobs
    });
    // Closed only if the thread could not start.
    JOBS.try_send(job).ok();
}

/// A browser has no such thread: the frame is decoded in place.
#[cfg(target_family = "wasm")]
fn send(job: Job) {
    thread_local!(static BOOTH: std::cell::RefCell<Booth> = Default::default());
    BOOTH.with_borrow_mut(|booth| booth.work(job));
}

impl Drop for Projector {
    fn drop(&mut self) {
        send(Job::Unload(self.id));
    }
}

/// The loaded films. They start at their second frame: the first is shown by
/// then.
#[derive(Default)]
struct Booth(HashMap<u64, (Playable, Option<Reader>)>);

impl Booth {
    fn work(&mut self, job: Job) {
        match job {
            Job::Load(id, film) => {
                self.0.insert(id, (film, None));
            }
            Job::Next(id, reply) => {
                let Some((film, reader)) = self.0.get_mut(&id) else {
                    return;
                };
                if reader.is_none() {
                    *reader = Reader::open(film);
                    if let Some(reader) = reader {
                        reader.next();
                    }
                }
                if let Some(frame) = reader.as_mut().and_then(Reader::next) {
                    reply.try_send(frame).ok();
                }
            }
            Job::Unload(id) => {
                self.0.remove(&id);
            }
        }
    }
}

/// All BGRA frames of a GIF, animated WebP or animated PNG, with their own
/// delays, scaled down to `side` and until they take at most `budget`. `None`
/// for a still picture, another format, or frames that would take more than
/// `crate::apng::MAX_FRAME_BYTES` at their own size.
pub(crate) fn decode_frames(bytes: &[u8], budget: usize, side: u32) -> Option<Vec<Frame>> {
    // Measured from the headers before decoding, so a picture that claims
    // huge frames or thousands of them is shown still instead.
    let measure = image_limits::measure(bytes)?;
    if !measure.fits(crate::apng::MAX_FRAME_BYTES as u64) {
        return None;
    }
    let own = (measure.width, measure.height);
    let sized = fitted_side(own, side);
    let (width, height) = sized.unwrap_or(own);
    let bytes_in_all = u64::from(width) * u64::from(height) * 4 * measure.frames;
    let fitted = fitted_size((width, height), bytes_in_all, budget as u64).or(sized);
    let frames = collect(frames_of(bytes)?, fitted)?;
    (frames.len() >= 2).then_some(frames)
}

/// The frames of a GIF, animated WebP or animated PNG; `None` for others.
fn frames_of<'a, B: AsRef<[u8]> + 'a>(bytes: B) -> Option<image::Frames<'a>> {
    let limits = image_limits::limits;
    Some(match sniff_format(bytes.as_ref())? {
        ImageFormat::Gif => {
            let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
            decoder.set_limits(limits()).ok()?;
            decoder.into_frames()
        }
        ImageFormat::Webp => {
            let mut decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            decoder.set_limits(limits()).ok()?;
            decoder.into_frames()
        }
        ImageFormat::Png if crate::apng::is_apng(bytes.as_ref()) => {
            PngDecoder::with_limits(Cursor::new(bytes), limits())
                .ok()?
                .apng()
                .ok()?
                .into_frames()
        }
        _ => return None,
    })
}

/// A decoded frame as GPUI paints it.
fn painted(mut frame: Frame, fitted: Option<(u32, u32)>) -> Frame {
    if let Some((width, height)) = fitted {
        *frame.buffer_mut() = image::imageops::thumbnail(frame.buffer(), width, height);
    }
    for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    frame
}

/// The size to scale frames of `size` to so that all of them, `bytes` at
/// their own size, take about `budget`; `None` if they fit already.
fn fitted_size(size: (u32, u32), bytes: u64, budget: u64) -> Option<(u32, u32)> {
    if bytes <= budget {
        return None;
    }
    let scale = (budget as f64 / bytes as f64).sqrt();
    let scaled = |side| ((f64::from(side) * scale) as u32).max(1);
    Some((scaled(size.0), scaled(size.1)))
}

/// All frames in GPUI's BGRA order, scaled to `fitted` if given, or `None`
/// if one fails or they would take more than `crate::apng::MAX_FRAME_BYTES`.
/// Each frame is scaled as it is decoded: holding all of them at full size
/// first took eight times the memory and colour conversion of what is kept.
fn collect(frames: image::Frames<'_>, fitted: Option<(u32, u32)>) -> Option<Vec<Frame>> {
    let mut out = Vec::new();
    let mut total = 0usize;
    for frame in frames {
        let frame = painted(frame.ok()?, fitted);
        total = total.saturating_add(frame.buffer().as_raw().len());
        if total > crate::apng::MAX_FRAME_BYTES {
            return None;
        }
        out.push(frame);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, RgbaImage};

    fn gif(delays_ms: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            for (ix, &delay) in delays_ms.iter().enumerate() {
                let picture = RgbaImage::from_pixel(4, 4, image::Rgba([ix as u8 * 100, 0, 0, 255]));
                encoder
                    .encode_frame(Frame::from_parts(
                        picture,
                        0,
                        0,
                        Delay::from_numer_denom_ms(delay, 1),
                    ))
                    .expect("encode");
            }
        }
        out
    }

    #[test]
    fn inline_frames_share_the_limit_and_keep_their_delays() {
        let bytes = gif(&[50, 100, 200]);
        let own = decode_frames(&bytes, 3 * 4 * 4 * 4, 800).expect("gif");
        assert!(own.iter().all(|f| f.buffer().dimensions() == (4, 4)));
        let delays: Vec<_> = own.iter().map(Frame::delay).collect();
        let frames = decode_frames(&bytes, 3 * 2 * 2 * 4, 800).expect("gif");
        assert!(frames.iter().all(|f| f.buffer().dimensions() == (2, 2)));
        assert_eq!(frames.iter().map(Frame::delay).collect::<Vec<_>>(), delays);
    }

    #[test]
    fn frames_are_scaled_only_past_the_budget() {
        assert_eq!(fitted_size((400, 200), 1000, 1000), None);
        assert_eq!(fitted_size((400, 200), 4000, 1000), Some((200, 100)));
        // Never to nothing.
        assert_eq!(fitted_size((400, 1), 4_000_000, 1), Some((1, 1)));
    }

    #[test]
    fn a_reader_gives_frame_after_frame_and_starts_over() {
        for kept in [false, true] {
            let film = Playable {
                file: File(Arc::new(gif(&[50, 0, 200]))),
                fitted: Some((2, 2)),
                kept,
            };
            let mut reader = Reader::open(&film).expect("gif");
            let frames: Vec<_> = std::iter::from_fn(|| reader.next()).take(4).collect();
            assert_eq!(
                frames.iter().map(delay_ms).collect::<Vec<_>>(),
                [50, 0, 200, 50]
            );
            // BGRA: the red of frame 1 moved to the third byte.
            let [blue, _, red, _] = frames[1].buffer().get_pixel(0, 0).0;
            assert!(red > 50 && blue < 20, "{red} {blue}");
            assert_eq!(frames[1].buffer().dimensions(), (2, 2));
            assert_eq!(frames[3].buffer(), frames[0].buffer());
        }
    }

    #[test]
    fn the_projector_goes_on_after_the_frame_that_is_shown() {
        let film = |delays: &[u32]| Playable {
            file: File(Arc::new(gif(delays))),
            fitted: None,
            kept: false,
        };
        let (send, frames) = async_channel::unbounded();
        let mut jobs = vec![
            Job::Load(1, film(&[20, 30, 40])),
            Job::Load(2, film(&[50, 60])),
        ];
        jobs.extend([1, 2, 1, 1].map(|id| Job::Next(id, send.clone())));
        jobs.push(Job::Unload(1));
        jobs.extend([1, 2].map(|id| Job::Next(id, send.clone())));
        let mut booth = Booth::default();
        jobs.into_iter().for_each(|job| booth.work(job));
        let played: Vec<_> = std::iter::from_fn(|| frames.try_recv().ok())
            .map(|frame| delay_ms(&frame))
            .collect();
        assert_eq!(played, [30, 60, 40, 20, 50]);
    }

    #[test]
    fn long_films_play_and_huge_ones_stand_still() {
        let measure = |width, height, frames| Measure {
            format: image_limits::PictureFormat::Image(image::ImageFormat::Gif),
            width,
            height,
            frames,
            frame_bytes: 0,
        };
        assert!(playable(&measure(498, 280, 5000)));
        assert!(playable(&measure(2000, 1500, 8)));
        assert!(!playable(&measure(2000, 1500, 80)));
        assert!(!playable(&measure(498, 280, 1)));
    }

    #[test]
    fn frames_are_as_long_as_they_are_drawn() {
        assert_eq!(fitted_side((498, 280), 800), None);
        assert_eq!(fitted_side((1600, 900), 800), Some((800, 450)));
        assert_eq!(fitted_side((4000, 1), 800), Some((800, 1)));
    }

    #[test]
    fn the_frame_budget_is_checked_from_the_headers() {
        let bytes = gif(&[50, 100, 200]);
        // Three frames of 4 × 4 RGBA pixels.
        assert!(diddy_core::image_limits::fits(&bytes, 3 * 4 * 4 * 4));
        assert!(!diddy_core::image_limits::fits(&bytes, 3 * 4 * 4 * 4 - 1));
    }

    #[test]
    fn a_single_frame_or_unknown_bytes_stand_still() {
        let first = |bytes: Vec<u8>| first_frame(Arc::new(bytes), 800);
        let still = first(gif(&[50])).expect("a picture");
        assert_eq!(still.frame.buffer().dimensions(), (4, 4));
        assert!(still.moves.is_none() && still.extra == 0);
        let bytes = gif(&[50, 50]);
        let size = bytes.len();
        let film = first(bytes).expect("a film");
        assert!(film.moves.is_some());
        assert_eq!(film.extra, size + 2 * 4 * 4 * 4);
        assert!(
            film.moves
                .is_some_and(|film| film.kept && film.fitted.is_none())
        );
        assert!(first(b"not a picture".to_vec()).is_none());
    }
}
