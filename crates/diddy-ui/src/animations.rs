//! Moving pictures (GIF, animated WebP and PNG) in timelines, avatars and
//! nameplates, decoded frame by frame while they play: see
//! [`crate::film_model`].
//!
//! One thread, the projector, holds the files and decodes (in a browser it is
//! done in place); the view that
//! shows a picture is asked to render again only when the frame shown is
//! over. Like GPUI, a picture stands still while no window of the app is
//! active or the system asks for reduced motion, and also under a sheet or
//! another screen of a phone.
//!
//! Profile pictures are small and many. Of those on a phone, and of originals
//! everywhere, all frames are decoded once, at the size they are shown, and
//! kept: see [`crate::avatar_film_model`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use web_time::{Duration, Instant};

use async_channel::{Sender, bounded};
use diddy_core::image_limits::{self, Measure};
use diddy_core::{CoreFuture, FetchFormat, MediaSourceRef};
#[cfg(not(target_family = "wasm"))]
use gpui::AppContext as _;
use gpui::{App, EntityId, Global, ImageFormat, RenderImage};
use image::codecs::png::PngDecoder;
use image::{AnimationDecoder as _, Frame, ImageDecoder as _};

use crate::avatar_film_model::{Ask, Cut, Decode, Dwell, Held, Pace, Turns, middle, pace};
use crate::components::sheet;
use crate::film_model::{Film, plays};
use crate::images::sniff_format;
use crate::media_budget::{self, Key, Source};
use crate::picture_retry;
use crate::picture_retry_model::Outcome;
use crate::picture_turn;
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
    /// The file of an avatar, cropped and scaled here, where what the server
    /// scales stands still.
    Original(String, u32),
    /// The file of a custom emoji or sticker, scaled here with its own aspect
    /// ratio, if it moves.
    Emoticon(String, u32),
    /// The file of a profile banner with its own aspect ratio, if it moves: what
    /// the server scales stands still.
    Banner(String),
    /// A file on this device: the user's background.
    File(PathBuf),
}

/// What [`moving`] has for a picture.
pub enum Moving {
    Loading,
    /// The frame to show now. A still picture has just the one.
    Ready(Arc<RenderImage>),
    /// No picture we can read, or it did not come. One that did not is asked
    /// for again.
    Failed,
}

enum Entry {
    Loading,
    Ready {
        film: Film<Arc<RenderImage>>,
        /// `None` for a still picture.
        rest: Option<Rest>,
    },
    /// No picture we can read. One that did not come is asked for again
    /// ([`picture_retry`]).
    Failed,
}

/// Where a film has its next frames from.
enum Rest {
    Projector(Projector),
    Kept(Kept),
    /// All of them are being decoded. The first one is shown meanwhile.
    Coming(Decode),
}

/// All frames of a film, and which is next.
struct Kept {
    frames: Vec<(Arc<RenderImage>, u32)>,
    next: usize,
}

impl Kept {
    fn next(&mut self) -> (Arc<RenderImage>, u32) {
        let frame = self.frames[self.next].clone();
        self.next = (self.next + 1) % self.frames.len();
        frame
    }
}

struct Films {
    entries: HashMap<Reel, Entry>,
    /// The next render each view asked for, so it is asked for once.
    wakes: HashMap<EntityId, Instant>,
    /// The views to redraw once a picture or a late frame is decoded.
    waiting: Waiting<Reel>,
    /// Avatars that may have a moving original.
    dwell: Dwell<Reel>,
    /// The views that lie under a sheet.
    held: Held<EntityId>,
    started: Instant,
}

impl Default for Films {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            wakes: HashMap::new(),
            waiting: Waiting::default(),
            dwell: Dwell::default(),
            held: Held::default(),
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
    moving_under(reel, side, view, sheet::covers_this(), cx)
}

/// [`moving`] while painting, when only the caller knows whether a sheet or
/// another screen lies over it (`covered`).
pub(crate) fn moving_under(
    reel: &Reel,
    side: u32,
    view: Option<EntityId>,
    covered: bool,
    cx: &mut App,
) -> Moving {
    let key = Key::Film(reel.clone());
    media_budget::draw(&key, view, cx);
    let playing = may_play(reel, view, covered, cx);
    let films = cx.default_global::<Films>();
    let now = films.now_ms();
    match films.entries.get_mut(reel) {
        Some(Entry::Ready { film, rest }) => {
            let (Some(rest), true) = (rest, playing) else {
                return Moving::Ready(film.shown().clone());
            };
            if matches!(rest, Rest::Coming(_)) {
                films.waiting.wait(reel.clone(), view);
                return Moving::Ready(film.shown().clone());
            }
            let mut turn = film.play(now);
            let mut asked = None;
            match rest {
                Rest::Projector(projector) if turn.ask => {
                    asked = Some((projector.id, projector.next()));
                }
                Rest::Kept(kept) if turn.ask => {
                    let (frame, delay) = kept.next();
                    if film.arrived(frame, delay, now) {
                        // The first frame, which was not drawn for longer than it lasts.
                        turn = film.play(now);
                        let (frame, delay) = kept.next();
                        film.arrived(frame, delay, now);
                    }
                }
                _ => {}
            }
            let shown = film.shown().clone();
            if let Some((id, next)) = asked {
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
            // What stands in for it stays while it is asked for again.
            return if picture_retry::is_missing(&key, cx) {
                Moving::Failed
            } else {
                Moving::Loading
            };
        }
        Some(Entry::Failed) => return Moving::Failed,
        None => {}
    }
    if !picture_retry::may_load(&key, view, cx) {
        return Moving::Failed;
    }
    let films = cx.default_global::<Films>();
    films.entries.insert(reel.clone(), Entry::Loading);
    films.waiting.wait(reel.clone(), view);
    load(reel.clone(), side, view, cx);
    if picture_retry::is_missing(&key, cx) {
        Moving::Failed
    } else {
        Moving::Loading
    }
}

/// Whether `reel` moves now where `view` draws it. A view under a sheet is drawn
/// again once that is gone.
fn may_play(reel: &Reel, view: Option<EntityId>, covered: bool, cx: &mut App) -> bool {
    if covered && let Some(view) = view {
        cx.default_global::<Films>().held.hold(view);
    }
    let small = matches!(
        reel,
        Reel::Avatar(..) | Reel::Original(..) | Reel::Emoticon(..) | Reel::Banner(_)
    );
    plays(cx.reduce_motion(), cx.active_window().is_some(), covered)
        && !(small && crate::settings::saves_power(cx))
}

/// A sheet has closed: what lay under it goes on.
pub(crate) fn uncovered(cx: &mut App) {
    let views = cx.default_global::<Films>().held.release();
    for view in views {
        cx.notify(view);
    }
}

/// The frame of the original of an avatar to show now, if it moves and is there.
/// `None` for one that stands still, and until it has been on screen for a
/// moment and is loaded.
pub fn original(
    mxc_uri: &str,
    pixels: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    file_that_moves(
        &Reel::Original(mxc_uri.to_owned(), pixels),
        pixels,
        view,
        cx,
    )
}

/// [`original`] of a custom emoji or sticker: not cropped.
pub fn emoticon(
    mxc_uri: &str,
    pixels: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    file_that_moves(
        &Reel::Emoticon(mxc_uri.to_owned(), pixels),
        pixels,
        view,
        cx,
    )
}

fn file_that_moves(
    reel: &Reel,
    pixels: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    if !cx.default_global::<Films>().entries.contains_key(reel) {
        if !may_play(reel, view, sheet::covers_this(), cx) {
            return None;
        }
        let films = cx.default_global::<Films>();
        let now = films.now_ms();
        if let Ask::In(wait) = films.dwell.drawn(reel, now) {
            if let Some(view) = view {
                wake_view(view, Duration::from_millis(wait), cx);
            }
            return None;
        }
    }
    match moving(reel, pixels, view, cx) {
        Moving::Ready(frame) => Some(frame),
        Moving::Loading | Moving::Failed => None,
    }
}

/// Whether `reel` is loaded and has more than one frame.
pub fn is_film(reel: &Reel, cx: &mut App) -> bool {
    matches!(
        cx.default_global::<Films>().entries.get(reel),
        Some(Entry::Ready { rest: Some(_), .. })
    )
}

/// Whether `reel` cannot be read or did not come, without loading it.
pub fn failed(reel: &Reel, cx: &mut App) -> bool {
    matches!(
        cx.default_global::<Films>().entries.get(reel),
        Some(Entry::Failed)
    ) || picture_retry::is_missing(&Key::Film(reel.clone()), cx)
}

/// How the frames of `reel` are kept, if all of them are.
fn kept_pace(reel: &Reel, side: u32, cx: &App) -> Option<Pace> {
    // A browser has no thread to decode a whole film on.
    if cfg!(target_family = "wasm") {
        return None;
    }
    let phone = crate::state::on_phone(cx);
    match reel {
        Reel::Original(..) | Reel::Emoticon(..) => Some(pace(side, phone)),
        Reel::Avatar(..) => phone.then(|| pace(side, phone)),
        Reel::Media(_) | Reel::Viewer(_) | Reel::Banner(_) | Reel::File(_) => None,
    }
}

thread_local! {
    static TURNS: RefCell<Turns<Sender<()>>> = RefCell::default();
}

/// The right to decode a film whole, until it is dropped.
struct Turn;

impl Turn {
    async fn wait() -> Self {
        let (ticket, called) = bounded(1);
        if TURNS.with_borrow_mut(|turns| turns.come(ticket)).is_none() {
            called.recv().await.ok();
        }
        Self
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(next) = TURNS.with_borrow_mut(Turns::leave) {
            next.try_send(()).ok();
        }
    }
}

/// Decodes a film whole, and not on the threads that the pictures of messages
/// wait for.
async fn decode_whole(
    _turn: Turn,
    bytes: Arc<Vec<u8>>,
    side: u32,
    shape: Shape,
    pace: Pace,
    cx: &gpui::AsyncApp,
) -> Option<First> {
    let file = bytes.clone();
    let first = cx
        .background_executor()
        .spawn_with_priority(gpui::Priority::Low, async move {
            whole_film(&bytes, side, shape, pace).or_else(|| first_frame(bytes, side))
        })
        .await;
    or_still(first, file, side, cx).await
}

/// Forgets a moving picture on its way that nothing shows any more, so that drawing it asks
/// again: whether it did.
fn forget_scrolled_past(reel: &Reel, view: Option<EntityId>, cx: &mut App) -> bool {
    let key = Key::Film(reel.clone());
    if picture_turn::still_wanted(media_budget::scrolled_past(&key, view, cx)) {
        return false;
    }
    picture_retry::unloaded(&key, cx);
    let films = cx.default_global::<Films>();
    films.entries.remove(reel);
    films.waiting.arrived(reel);
    true
}

fn load(reel: Reel, side: u32, view: Option<EntityId>, cx: &mut App) {
    let kept = kept_pace(&reel, side, cx);
    let shape = match reel {
        Reel::Emoticon(..) => Shape::Whole,
        _ => Shape::Square,
    };
    let core = |cx: &App| AppState::global(cx).read(cx).core().clone();
    // Downloaded in turns, see [`picture_turn`].
    let queued = matches!(
        &reel,
        Reel::Media((source, format)) if picture_turn::needs_turn(source, *format)
    );
    let request: CoreFuture<Arc<Vec<u8>>> = match &reel {
        Reel::Media((source, format)) => {
            let (core, source, format) = (core(cx), source.clone(), *format);
            // Asks the core once it is awaited: it starts at once, and the turn comes first.
            Box::pin(async move { core.fetch_media_source(source, format).await })
        }
        Reel::Viewer(source) => core(cx).fetch_media_source(source.clone(), FetchFormat::File),
        Reel::Avatar(uri, pixels) => {
            core(cx).fetch_animated_thumbnail(uri.clone(), *pixels, *pixels)
        }
        Reel::Original(uri, _) | Reel::Emoticon(uri, _) | Reel::Banner(uri) => {
            let original = core(cx).fetch_moving_original(uri.clone());
            Box::pin(async move { Ok(original.await?.unwrap_or_default()) })
        }
        Reel::File(path) => {
            let path = path.clone();
            #[cfg(target_family = "wasm")]
            {
                Box::pin(async move {
                    Ok(Arc::new(
                        diddy_core::chosen_files::background::read(&path.to_string_lossy()).await?,
                    ))
                })
            }
            #[cfg(not(target_family = "wasm"))]
            {
                Box::pin(cx.background_spawn(async move { Ok(Arc::new(std::fs::read(path)?)) }))
            }
        }
    };
    cx.spawn(async move |cx| {
        let place = if queued {
            Some(picture_turn::Turn::wait().await)
        } else {
            None
        };
        // One that was scrolled past while it waited is not downloaded.
        if place.is_some() && cx.update(|cx| forget_scrolled_past(&reel, view, cx)) {
            return;
        }
        let result = request.await;
        drop(place);
        if let Err(err) = &result
            && matches!(reel, Reel::Original(..) | Reel::Emoticon(..))
        {
            tracing::debug!("{err:#}");
            // Perhaps there was no connection: asked again after a while.
            cx.update(|cx| {
                let films = cx.default_global::<Films>();
                films.entries.remove(&reel);
                let redraw = films.waiting.arrived(&reel);
                let now = films.now_ms();
                films.dwell.failed(reel, now);
                waiting::redraw(redraw, cx);
            });
            return;
        }
        // Where nothing is shown yet, the first frame does not wait for the others.
        let (at_once, later) = match reel {
            Reel::Original(..) | Reel::Emoticon(..) => (kept, None),
            _ => (None, kept),
        };
        let file = result.as_ref().ok().cloned();
        let (turn, decoder) = match at_once {
            Some(_) => (Some(Turn::wait().await), None),
            None => (None, crate::media_decoder::Decoder::acquire().await),
        };
        let key = Key::Film(reel.clone());
        // One that did not come is remembered also off screen, or scrolling
        // would ask for it each time.
        if result.is_ok() && cx.update(|cx| forget_scrolled_past(&reel, view, cx)) {
            return;
        }
        let decoded = match (result, decoder) {
            // The original stands still.
            (Ok(bytes), _) if bytes.is_empty() => Some(None),
            (Ok(bytes), _) if let (Some(pace), Some(turn)) = (at_once, turn) => {
                Some(decode_whole(turn, bytes, side, shape, pace, cx).await)
            }
            (Ok(bytes), Some(worker)) => {
                let file = bytes.clone();
                let first = worker.run(move || first_frame(bytes, side)).await;
                Some(or_still(first, file, side, cx).await)
            }
            (Ok(_), None) => None,
            (Err(err), _) => {
                tracing::debug!("loading a moving picture failed: {err:#}");
                None
            }
        };
        let mut outcome = Outcome::of(decoded);
        let mut whole = None;
        if let Outcome::Ready(first) = &mut outcome
            && first.moves.is_some()
            && let Some(pace) = later
        {
            static IDS: AtomicU64 = AtomicU64::new(0);
            let id = Decode(IDS.fetch_add(1, Ordering::Relaxed));
            whole = Some((pace, id));
            (first.moves, first.extra) = (Some(Moves::Later(id)), 0);
        }
        cx.update(|cx| {
            picture_retry::loaded(&key, &outcome, cx);
            match outcome {
                Outcome::Ready(first) => arrived(&reel, Some(first), cx),
                Outcome::Broken => arrived(&reel, None, cx),
                Outcome::Missing => {
                    let films = cx.default_global::<Films>();
                    films.entries.remove(&reel);
                    let redraw = films.waiting.arrived(&reel);
                    waiting::redraw(redraw, cx);
                }
            }
        });
        if let (Some((pace, id)), Some(bytes)) = (whole, file) {
            let turn = Turn::wait().await;
            if cx.update(|cx| is_coming(&reel, id, cx)) {
                let film = decode_whole(turn, bytes, side, shape, pace, cx).await;
                cx.update(|cx| {
                    if is_coming(&reel, id, cx) {
                        arrived(&reel, film, cx);
                    }
                });
            }
        }
    })
    .detach();
}

/// Whether `reel` waits for all of its frames and was not evicted meanwhile.
fn is_coming(reel: &Reel, id: Decode, cx: &mut App) -> bool {
    let entry = cx.default_global::<Films>().entries.get(reel);
    let Some(Entry::Ready { rest, .. }) = entry else {
        return false;
    };
    matches!(rest, Some(Rest::Coming(pending)) if pending.accepts(id))
}

/// Shows `reel` from its first frame on.
fn arrived(reel: &Reel, first: Option<First>, cx: &mut App) {
    if let Some(First {
        frame,
        moves,
        extra,
    }) = first
    {
        let (image, delay) = ready_frame(frame);
        if let (Reel::Avatar(uri, pixels), Some(Moves::Later(_))) = (reel, &moves) {
            crate::images::keep_still(uri, *pixels, image.clone(), cx);
        }
        let rest = moves.map(|moves| match moves {
            Moves::Decoded(frames) => {
                let others = frames.into_iter().map(ready_frame);
                let all = std::iter::once((image.clone(), delay)).chain(others);
                Rest::Kept(Kept {
                    frames: all.collect(),
                    next: 1,
                })
            }
            Moves::Playable(film) => Rest::Projector(Projector::load(film)),
            Moves::Later(id) => Rest::Coming(id),
        });
        let films = cx.default_global::<Films>();
        let film = Film::new(image.clone(), delay, films.now_ms());
        let entry = Entry::Ready { film, rest };
        films.entries.insert(reel.clone(), entry);
        media_budget::ready(Key::Film(reel.clone()), vec![image], extra, cx);
    } else {
        let films = cx.default_global::<Films>();
        films.entries.insert(reel.clone(), Entry::Failed);
    }
    let redraw = cx.default_global::<Films>().waiting.arrived(reel);
    waiting::redraw(redraw, cx);
}

/// A decoded frame for the window, and how long it is shown.
fn ready_frame(frame: Frame) -> (Arc<RenderImage>, u32) {
    let delay = delay_ms(&frame);
    (Arc::new(RenderImage::new(vec![frame])), delay)
}

/// Takes the next frame of `reel` when the projector has it, for the film `id`.
fn ask(reel: Reel, id: u64, next: async_channel::Receiver<Frame>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let Ok(frame) = next.recv().await else {
            // Evicted meanwhile, or nothing more can be read: it stands still.
            return;
        };
        let (image, delay) = ready_frame(frame);
        cx.update(|cx| {
            let films = cx.default_global::<Films>();
            let now = films.now_ms();
            let Some(Entry::Ready { film, rest }) = films.entries.get_mut(&reel) else {
                return;
            };
            // Loaded again since: that film has asked for its own.
            if !matches!(rest, Some(Rest::Projector(projector)) if projector.id == id) {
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
    moves: Option<Moves>,
    /// The bytes kept besides the frame.
    extra: usize,
}

impl First {
    /// Of a picture that is not played.
    fn still(frame: Frame) -> Self {
        Self {
            frame,
            moves: None,
            extra: 0,
        }
    }
}

enum Moves {
    Playable(Playable),
    /// The other frames.
    Decoded(Vec<Frame>),
    /// They follow.
    Later(Decode),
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

/// Whether the picture in `bytes` is one that [`moving`] plays.
pub(crate) fn moves(bytes: &[u8]) -> bool {
    image_limits::measure(bytes).is_some_and(|measure| playable(&measure))
}

/// The first frame of a picture, or all there is of a still one. In a browser `None` for a still
/// one: see [`or_still`].
fn first_frame(bytes: Arc<Vec<u8>>, side: u32) -> Option<First> {
    film_start(bytes.clone(), side).or_else(|| {
        if cfg!(target_family = "wasm") {
            return None;
        }
        crate::preview_shrink::decode(&bytes, side).map(First::still)
    })
}

/// `first`, or in a browser the still picture in `file`, which it decodes off the page's thread.
async fn or_still(
    first: Option<First>,
    file: Arc<Vec<u8>>,
    side: u32,
    cx: &gpui::AsyncApp,
) -> Option<First> {
    if first.is_some() || !cfg!(target_family = "wasm") {
        return first;
    }
    let still = crate::media_decoder::still(file, side, cx).await;
    still.map(First::still)
}

/// The first frame of a picture that is played.
fn film_start(bytes: Arc<Vec<u8>>, side: u32) -> Option<First> {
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
                moves: Some(Moves::Playable(Playable { file, fitted, kept })),
                extra,
            });
        }
    }
    None
}

/// What of a picture is kept when all its frames are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// The middle, as an avatar shows it.
    Square,
    /// All of it.
    Whole,
}

/// All frames that are shown at `pace`, cut to `shape`, at most `side` pixels
/// long. `None` for a still picture and for one that breaks off.
fn whole_film(bytes: &[u8], side: u32, shape: Shape, pace: Pace) -> Option<First> {
    let measure = image_limits::measure(bytes).filter(playable)?;
    let (width, height) = (measure.width, measure.height);
    let ((left, top), part, to) = match shape {
        Shape::Square => {
            let (left, top, square) = middle(width, height);
            let to = square.min(side);
            ((left, top), (square, square), (to, to))
        }
        Shape::Whole => {
            let size = (width, height);
            ((0, 0), size, fitted_side(size, side).unwrap_or(size))
        }
    };
    let mut cut = Cut::new(pace);
    for frame in frames_of(bytes)? {
        let frame = frame.ok()?;
        cut.push(delay_ms(&frame), || {
            let picture = frame.into_buffer();
            let part = image::imageops::crop_imm(&picture, left, top, part.0, part.1);
            painted(Frame::new(part.to_image()), Some(to))
        });
    }
    let mut frames = cut.done().into_iter().map(|(frame, shown_ms)| {
        let delay = image::Delay::from_numer_denom_ms(shown_ms, 1);
        Frame::from_parts(frame.into_buffer(), 0, 0, delay)
    });
    let frame = frames.next()?;
    let others: Vec<_> = frames.collect();
    let extra = others.iter().map(|frame| frame.buffer().len()).sum();
    (!others.is_empty()).then_some(First {
        frame,
        moves: Some(Moves::Decoded(others)),
        extra,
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
        gif_of((4, 4), delays_ms)
    }

    fn gif_of((width, height): (u32, u32), delays_ms: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            for (ix, &delay) in delays_ms.iter().enumerate() {
                let color = image::Rgba([ix as u8 * 100, 0, 0, 255]);
                let picture = RgbaImage::from_pixel(width, height, color);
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
    fn an_avatar_is_kept_whole_as_small_as_it_is_shown() {
        let pace = Pace {
            beat_ms: 50,
            most: 48,
        };
        let film = whole_film(&gif(&[50, 100, 30]), 2, Shape::Square, pace).expect("a film");
        let Some(Moves::Decoded(others)) = film.moves else {
            panic!("all frames");
        };
        assert_eq!(film.extra, others.len() * 2 * 2 * 4);
        let shown: Vec<_> = std::iter::once(&film.frame).chain(&others).collect();
        assert!(
            shown
                .iter()
                .all(|frame| frame.buffer().dimensions() == (2, 2))
        );
        let delays: Vec<_> = shown.iter().map(|frame| delay_ms(frame)).collect();
        assert_eq!(delays, [50, 100, 50]);
        // BGRA.
        let [blue, _, red, _] = shown[1].buffer().get_pixel(0, 0).0;
        assert!(red > 50 && blue < 20, "{red} {blue}");
        assert!(whole_film(&gif(&[50]), 2, Shape::Square, pace).is_none());
        // Shorter than a beat: nothing would be seen to move.
        assert!(whole_film(&gif(&[20, 20]), 2, Shape::Square, pace).is_none());
    }

    #[test]
    fn a_wide_emoji_is_not_cropped() {
        let pace = Pace {
            beat_ms: 50,
            most: 48,
        };
        let size = |shape| {
            let film = whole_film(&gif_of((16, 8), &[50, 100]), 4, shape, pace).expect("a film");
            let Some(Moves::Decoded(others)) = film.moves else {
                panic!("all frames");
            };
            assert!(!others.is_empty());
            let all = std::iter::once(&film.frame).chain(&others);
            let mut sizes: Vec<_> = all.map(|frame| frame.buffer().dimensions()).collect();
            sizes.dedup();
            sizes
        };
        assert_eq!(size(Shape::Whole), [(4, 2)]);
        assert_eq!(size(Shape::Square), [(4, 4)]);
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
        assert_eq!(film.extra, size + 2 * 4 * 4 * 4);
        assert!(matches!(
            film.moves,
            Some(Moves::Playable(film)) if film.kept && film.fitted.is_none()
        ));
        assert!(first(b"not a picture".to_vec()).is_none());
    }
}
