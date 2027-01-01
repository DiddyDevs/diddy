//! Decoded pictures of timeline media, blurhash placeholders and the state of
//! "Save" downloads.
//!
//! The core caches downloaded bytes; how long the pixels stay is up to
//! [`crate::media_budget`]. Full-size images load separately
//! ([`crate::originals`]). Each result redraws the views waiting for it
//! ([`crate::waiting`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(not(target_family = "wasm"))]
use std::time::Duration;

use diddy_core::media_stream::{MediaStream, video_playback_dir};
use diddy_core::{
    Core, CoreFuture, EventContent, EventItem, FetchFormat, MediaContent, MediaKind, MediaPreview,
    MediaSourceRef,
};
use gpui::{App, AppContext as _, AsyncApp, EntityId, Global, IntoElement, RenderImage};
use image::{Frame, RgbaImage};

use crate::animations::Reel;
use crate::download_mark::mark_from_internet;
use crate::failed_action::FailedAction;
use crate::media_budget::{self, Key, Source};
#[cfg(not(target_family = "wasm"))]
use crate::media_model::save_percent;
use crate::media_model::{
    VIDEO_EXTENSIONS, VIDEO_HEAD_BYTES, blurhash_rgba, safe_file_name, video_container,
};
use crate::message_model::Available;
use crate::picture_retry;
use crate::picture_retry_model::Outcome;
use crate::picture_turn;
use crate::state::AppState;
use crate::waiting::{self, Waiting};
use crate::watchers::{self, Watched};

pub use crate::media_model::SaveState;

/// The most the frames of one picture of a profile frame or effect may take.
/// GPUI plays them, each effect from its own start, so it needs them all.
const LAYER_FRAME_BUDGET: usize = 12 * 1024 * 1024;
/// The longest side of such a picture: twice what a profile card shows.
const LAYER_SIDE: u32 = 800;
/// How often a save looks how far its download is.
#[cfg(not(target_family = "wasm"))]
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

enum Entry {
    Loading,
    Ready(Arc<RenderImage>),
    /// No picture we can read. One that did not come is asked for again
    /// ([`picture_retry`]).
    Failed,
}

/// A video being fetched for the system's player, or why that failed.
#[derive(Clone, Debug)]
pub enum PlayState {
    Opening,
    Failed(String),
}

/// Maximum blurhash stand-ins kept in GPU atlas at once; unbounded blurhashes
/// can permanently pin 4 MiB GPU atlas pages.
const MAX_BLURS: usize = 128;

#[derive(Default)]
struct MediaUi {
    previews: HashMap<Source, Entry>,
    previews_waiting: Waiting<Source>,
    /// Pictures of profile frames and effects.
    layers: HashMap<MediaSourceRef, Entry>,
    layers_waiting: Waiting<MediaSourceRef>,
    /// Bounded LRU of decoded blurhash placeholders.
    blurs: HashMap<(String, u32, u32), Option<Arc<RenderImage>>>,
    blur_order: VecDeque<(String, u32, u32)>,
    saves: HashMap<MediaSourceRef, SaveState>,
    /// The downloads of the saves that "Cancel" can stop.
    downloads: HashMap<MediaSourceRef, MediaStream>,
    plays: HashMap<MediaSourceRef, PlayState>,
    /// Spoilers clicked open this session, by message and source.
    revealed: HashSet<String>,
}

impl Global for MediaUi {}

/// The inline picture of a message, or `None` while it loads or if it failed:
/// one frame, no bigger than the screen shows it.
///
/// `view` is the view drawing it (`window.current_view()`, or
/// `cx.entity_id()` in a view's own render), redrawn once it arrives; `None`
/// redraws every window.
pub fn preview(
    preview: &MediaPreview,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let key = (preview.source.clone(), preview.format);
    let side = crate::preview_shrink::side();
    let preview = preview.clone();
    still(key, side, view, cx, move |core| core.fetch_preview(preview))
}

/// [`preview`] of a picture inside a text: an emoji or an inline picture.
pub fn text_picture(
    source: MediaSourceRef,
    format: FetchFormat,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    // Servers send the next bigger of the sizes they keep.
    let asked = match format {
        FetchFormat::Thumbnail { width, height } => width.max(height),
        FetchFormat::File => u32::MAX,
    };
    let side = asked.min(crate::preview_shrink::side());
    let key = (source, format);
    still(key.clone(), side, view, cx, move |core| {
        core.fetch_media_source(key.0, format)
    })
}

/// Keep the final pixels directly so GPUI cannot decode a second copy or
/// turn a still fallback into an unbounded multi-frame GIF.
fn still(
    key: Source,
    side: u32,
    view: Option<EntityId>,
    cx: &mut App,
    fetch: impl FnOnce(&Core) -> CoreFuture<Arc<Vec<u8>>> + 'static,
) -> Option<Arc<RenderImage>> {
    media_budget::draw(&Key::Preview(key.clone()), view, cx);
    let ui = cx.default_global::<MediaUi>();
    match ui.previews.get(&key) {
        Some(Entry::Ready(image)) => return Some(image.clone()),
        Some(Entry::Failed) => return None,
        Some(Entry::Loading) => {
            ui.previews_waiting.wait(key, view);
            return None;
        }
        None => {}
    }
    if !picture_retry::may_load(&Key::Preview(key.clone()), view, cx) {
        return None;
    }
    let ui = cx.default_global::<MediaUi>();
    ui.previews_waiting.wait(key.clone(), view);
    ui.previews.insert(key.clone(), Entry::Loading);
    let core = AppState::global(cx).read(cx).core().clone();
    let queued = picture_turn::needs_turn(&key.0, key.1);
    cx.spawn(async move |cx| {
        let turn = if queued {
            Some(picture_turn::Turn::wait().await)
        } else {
            None
        };
        // One that was scrolled past while it waited is not downloaded.
        if turn.is_some() && cx.update(|cx| forget_scrolled_past(&key, view, cx)) {
            return;
        }
        // The core is asked now, not before: it starts at once.
        let result = fetch(&core).await;
        drop(turn);
        let decoder = crate::media_decoder::Decoder::acquire().await;
        // One that did not come is remembered also off screen, or scrolling
        // would ask for it each time.
        if result.is_ok() && cx.update(|cx| forget_scrolled_past(&key, view, cx)) {
            return;
        }
        let decoded = match (result, decoder) {
            (Ok(bytes), Some(worker)) => Some(
                worker
                    .run(move || crate::preview_shrink::decode(&bytes, side))
                    .await,
            ),
            (Ok(_), None) => None,
            (Err(err), _) => {
                tracing::debug!("loading preview failed: {err:#}");
                None
            }
        };
        cx.update(|cx| {
            let outcome = Outcome::of(decoded);
            picture_retry::loaded(&Key::Preview(key.clone()), &outcome, cx);
            let ui = cx.default_global::<MediaUi>();
            let redraw = ui.previews_waiting.arrived(&key);
            match outcome {
                Outcome::Ready(frame) => {
                    let image = Arc::new(RenderImage::new(vec![frame]));
                    ui.previews.insert(key.clone(), Entry::Ready(image.clone()));
                    media_budget::ready(Key::Preview(key), vec![image], 0, cx);
                }
                Outcome::Broken => {
                    ui.previews.insert(key, Entry::Failed);
                }
                Outcome::Missing => {
                    ui.previews.remove(&key);
                }
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

/// Forgets a picture on its way that nothing shows any more, so that drawing it asks again:
/// whether it did.
fn forget_scrolled_past(key: &Source, view: Option<EntityId>, cx: &mut App) -> bool {
    let picture = Key::Preview(key.clone());
    if picture_turn::still_wanted(media_budget::scrolled_past(&picture, view, cx)) {
        return false;
    }
    picture_retry::unloaded(&picture, cx);
    let cache = cx.default_global::<MediaUi>();
    cache.previews.remove(key);
    cache.previews_waiting.arrived(key);
    true
}

pub(crate) fn evict_preview(source: &Source, cx: &mut App) {
    cx.default_global::<MediaUi>().previews.remove(source);
}

/// A picture of a profile frame or effect with all its frames, or `None`
/// while it loads or if it failed. `view` as for [`preview`].
pub fn layer(
    source: &MediaSourceRef,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    media_budget::draw(&Key::Layer(source.clone()), view, cx);
    let ui = cx.default_global::<MediaUi>();
    match ui.layers.get(source) {
        Some(Entry::Ready(image)) => return Some(image.clone()),
        Some(Entry::Failed) => return None,
        Some(Entry::Loading) => {
            ui.layers_waiting.wait(source.clone(), view);
            return None;
        }
        None => {}
    }
    if !picture_retry::may_load(&Key::Layer(source.clone()), view, cx) {
        return None;
    }
    let ui = cx.default_global::<MediaUi>();
    ui.layers.insert(source.clone(), Entry::Loading);
    ui.layers_waiting.wait(source.clone(), view);
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), FetchFormat::File);
    let source = source.clone();
    cx.spawn(async move |cx| {
        let decoded = match request.await {
            Ok(bytes) => Some(
                cx.background_spawn(async move { decode_layer(&bytes) })
                    .await,
            ),
            Err(err) => {
                tracing::debug!("loading {} failed: {err:#}", source.uri());
                None
            }
        };
        cx.update(|cx| {
            let outcome = Outcome::of(decoded);
            picture_retry::loaded(&Key::Layer(source.clone()), &outcome, cx);
            let ui = cx.default_global::<MediaUi>();
            let redraw = ui.layers_waiting.arrived(&source);
            match outcome {
                Outcome::Ready(frames) => {
                    let image = Arc::new(RenderImage::new(frames));
                    ui.layers
                        .insert(source.clone(), Entry::Ready(image.clone()));
                    media_budget::ready(Key::Layer(source), vec![image], 0, cx);
                }
                Outcome::Broken => {
                    ui.layers.insert(source, Entry::Failed);
                }
                Outcome::Missing => {
                    ui.layers.remove(&source);
                }
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

pub(crate) fn evict_layer(source: &MediaSourceRef, cx: &mut App) {
    cx.default_global::<MediaUi>().layers.remove(source);
}

/// Every frame of a picture that may move; the first one of an animation too
/// big to play.
fn decode_layer(bytes: &[u8]) -> Option<Vec<Frame>> {
    crate::animations::decode_frames(bytes, LAYER_FRAME_BUDGET, LAYER_SIDE)
        .or_else(|| crate::preview_shrink::decode(bytes, LAYER_SIDE).map(|frame| vec![frame]))
}

/// Whether there is no picture to show: it cannot be read, e.g. because it is
/// an SVG, or it did not come. One that did not may still arrive.
pub fn failed(source: &MediaSourceRef, format: FetchFormat, cx: &mut App) -> bool {
    let key = (source.clone(), format);
    matches!(
        cx.default_global::<MediaUi>().previews.get(&key),
        Some(Entry::Failed)
    ) || picture_retry::is_missing(&Key::Preview(key.clone()), cx)
        || crate::animations::failed(&Reel::Media(key), cx)
}

/// A blurred stand-in for a picture, decoded once per hash and box size.
pub fn blurhash_image(hash: &str, size: (f32, f32), cx: &mut App) -> Option<Arc<RenderImage>> {
    // The blur is smooth, so a few dozen pixels per side are plenty.
    let width = 32;
    let height = ((width as f32 * size.1 / size.0.max(1.)).round() as u32).clamp(8, 64);
    let key = (hash.to_owned(), width, height);
    {
        let ui = cx.default_global::<MediaUi>();
        if let Some(cached) = ui.blurs.get(&key) {
            let result = cached.clone();
            if let Some(pos) = ui.blur_order.iter().position(|k| k == &key) {
                ui.blur_order.remove(pos);
            }
            ui.blur_order.push_back(key);
            return result;
        }
    }
    let image = blurhash_rgba(hash, width, height).and_then(|mut rgba| {
        // GPUI paints BGRA.
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let buffer = RgbaImage::from_raw(width, height, rgba)?;
        Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
    });
    let mut evicted = Vec::new();
    {
        let ui = cx.default_global::<MediaUi>();
        while ui.blurs.len() >= MAX_BLURS {
            let Some(oldest) = ui.blur_order.pop_front() else {
                break;
            };
            if let Some(Some(old)) = ui.blurs.remove(&oldest) {
                evicted.push(old);
            }
        }
        ui.blur_order.push_back(key.clone());
        ui.blurs.insert(key, image.clone());
    }
    for old in evicted {
        cx.drop_image(old, None);
    }
    image
}

pub(crate) fn blur_usage(cx: &mut App) -> media_budget::Usage {
    let blurs = &cx.default_global::<MediaUi>().blurs;
    media_budget::Usage {
        kind: "blurred stand-ins",
        entries: blurs.len(),
        bytes: blurs
            .values()
            .flatten()
            .map(|image| media_budget::pixel_bytes(image))
            .sum(),
    }
}

/// Whether the spoiler picture under `key` was clicked open.
pub fn is_revealed(key: &str, cx: &mut App) -> bool {
    cx.default_global::<MediaUi>().revealed.contains(key)
}

/// Shows the spoiler picture under `key` from now on.
pub fn reveal(key: &str, cx: &mut App) {
    cx.default_global::<MediaUi>()
        .revealed
        .insert(key.to_owned());
    cx.refresh_windows();
}

pub fn save_state(source: &MediaSourceRef, cx: &mut App) -> Option<SaveState> {
    cx.default_global::<MediaUi>().saves.get(source).cloned()
}

fn set_save_state(source: &MediaSourceRef, state: SaveState, cx: &mut App) {
    cx.default_global::<MediaUi>()
        .saves
        .insert(source.clone(), state);
    cx.refresh_windows();
}

/// Leaves nothing of the save of `source`.
fn forget_save(source: &MediaSourceRef, cx: &mut App) {
    cx.default_global::<MediaUi>().saves.remove(source);
    cx.refresh_windows();
}

fn end_save(source: &MediaSourceRef, result: Result<PathBuf, String>, cx: &mut App) {
    let ui = cx.default_global::<MediaUi>();
    ui.downloads.remove(source);
    match ui.saves.get(source).and_then(|state| state.ended(result)) {
        Some(state) => set_save_state(source, state, cx),
        None => forget_save(source, cx),
    }
}

/// Redraws the view that calls this as the save `state` goes on. A spinner does not: it turns on
/// the GPU.
pub fn watch_save(state: &Option<SaveState>) -> Option<impl IntoElement + use<>> {
    state
        .as_ref()
        .is_some_and(SaveState::is_saving)
        .then(|| watchers::watch(Watched::Saves))
}

/// Asks where to save the file, downloads it (decrypting if needed) and
/// writes it there. Progress and errors show up on the file's card.
pub fn save(media: &MediaContent, cx: &mut App) {
    start_save(media, false, cx);
}

/// [`save`] from a message's menu. A picture or sticker has no card, so a save of one that fails
/// is told in a notice.
pub fn save_from_menu(media: &MediaContent, cx: &mut App) {
    let no_card = matches!(media.kind, MediaKind::Image | MediaKind::Sticker);
    start_save(media, no_card, cx);
}

/// Takes what the menu of a file's message offers from where its save is.
pub fn fill_in(available: &mut Available, event: &EventItem, cx: &App) {
    let EventContent::Media(media) = &event.content else {
        return;
    };
    let state = cx
        .try_global::<MediaUi>()
        .and_then(|ui| ui.saves.get(&media.source));
    available.saving(state, OPENS_OTHER_APPS);
}

/// [`end_save`], with the notice for a failure that nothing else shows.
fn finish_save(
    source: &MediaSourceRef,
    result: Result<PathBuf, String>,
    tells: bool,
    cx: &mut App,
) {
    end_save(source, result, cx);
    if tells && let Some(SaveState::Failed(error)) = save_state(source, cx) {
        FailedAction::SaveFile.tell(&anyhow::Error::msg(error), cx);
    }
}

fn start_save(media: &MediaContent, tells: bool, cx: &mut App) {
    let source = media.source.clone();
    if !SaveState::may_start(cx.default_global::<MediaUi>().saves.get(&source)) {
        return;
    }
    let name = safe_file_name(&media.filename);
    let size = media.size;
    let prompt = crate::choose_place(cx, &name);
    // Downloaded only once the user has picked a place, so cancelling is free.
    let core = AppState::global(cx).read(cx).core().clone();
    set_save_state(&source, SaveState::Choosing, cx);
    cx.spawn(async move |cx| {
        let path = match prompt.await {
            Ok(Ok(Some(path))) => path,
            Ok(Err(err)) => {
                let error = format!("{err:#}");
                cx.update(|cx| finish_save(&source, Err(error), tells, cx));
                return;
            }
            // The dialog was closed: forget the attempt.
            Ok(Ok(None)) | Err(_) => {
                cx.update(|cx| forget_save(&source, cx));
                return;
            }
        };
        let result = match download(&core, &source, size, path.clone(), cx).await {
            Ok(()) => {
                let saved = path.clone();
                cx.background_spawn(async move { mark_from_internet(&saved) })
                    .await;
                Ok(path)
            }
            Err(err) => {
                tracing::warn!("saving a file failed: {err:#}");
                Err(format!("{err:#}"))
            }
        };
        cx.update(|cx| finish_save(&source, result, tells, cx));
    })
    .detach();
}

/// Writes the file to `path`, streamed to disk (#640): a big video is never held in memory. How far
/// it is shows meanwhile, and [`cancel_save`] stops it.
#[cfg(not(target_family = "wasm"))]
async fn download(
    core: &Core,
    source: &MediaSourceRef,
    stated_size: Option<u64>,
    path: PathBuf,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    // Without the stated size: nothing is shown before the end, so an encrypted file can stay
    // held back until its hash was checked.
    let stream = core.stream_media(source, None)?;
    cx.update(|cx| {
        let downloads = &mut cx.default_global::<MediaUi>().downloads;
        downloads.insert(source.clone(), stream.clone());
        set_save_state(source, SaveState::Saving(None), cx);
    });
    let shown = source.clone();
    // Stops with this function.
    let _progress = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(PROGRESS_EVERY).await;
            if !cx.update(|cx| show_progress(&shown, stated_size, cx)) {
                break;
            }
        }
    });
    core.save_stream(stream, path).await
}

/// The file comes whole into memory and the browser saves it: nothing to show or to stop.
#[cfg(target_family = "wasm")]
async fn download(
    core: &Core,
    source: &MediaSourceRef,
    _stated_size: Option<u64>,
    path: PathBuf,
    _cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    core.save_media(source, path).await
}

/// Puts how far the download of `source` is on what shows it. Whether there is still one.
#[cfg(not(target_family = "wasm"))]
fn show_progress(source: &MediaSourceRef, stated_size: Option<u64>, cx: &mut App) -> bool {
    let ui = cx.default_global::<MediaUi>();
    let Some(stream) = ui.downloads.get(source) else {
        return false;
    };
    let progress = stream.progress();
    let percent = save_percent(
        progress.received,
        progress.total,
        stated_size,
        progress.done,
    );
    let next = ui
        .saves
        .get(source)
        .and_then(|state| state.progressed(percent));
    if let Some(next) = next {
        ui.saves.insert(source.clone(), next);
        // Not `refresh_windows`, which draws everything anew.
        watchers::redraw(Watched::Saves, cx);
    }
    true
}

/// Stops the download of a file that is being saved.
pub fn cancel_save(source: &MediaSourceRef, cx: &mut App) {
    let ui = cx.default_global::<MediaUi>();
    let Some(next) = ui.saves.get(source).and_then(SaveState::cancelled) else {
        return;
    };
    if let Some(stream) = ui.downloads.remove(source) {
        stream.cancel();
    }
    set_save_state(source, next, cx);
}

/// Shows a saved file in its folder. One that is no longer there is offered for download again.
pub fn show_saved(source: &MediaSourceRef, cx: &mut App) {
    let Some(SaveState::Saved(path)) = save_state(source, cx) else {
        return;
    };
    if path.exists() {
        cx.reveal_path(&path);
    } else {
        forget_save(source, cx);
    }
}

pub fn play_state(source: &MediaSourceRef, cx: &mut App) -> Option<PlayState> {
    cx.default_global::<MediaUi>().plays.get(source).cloned()
}

/// Creates the playback folder and makes sure it cannot be shared with or
/// replaced by another local user. On Unix, directories that others can
/// write are narrowed to `0700` or fail when another user owns them.
fn prepare_playback_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let metadata = std::fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "playback directory is not a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// The extension the content of the file at `path` calls for. `None` for
/// anything but a regular file that is a video.
fn video_extension_of(path: &Path) -> Option<&'static str> {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(VIDEO_HEAD_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    video_container(&head)
}

/// The file a previous Play left for `tag`, if it still is what its name says.
/// Only `<tag>.<extension>` counts, so a file an older Diddy left under the
/// sender's name is never opened.
fn ready_video(dir: &Path, tag: &str) -> Option<PathBuf> {
    VIDEO_EXTENSIONS.iter().find_map(|&extension| {
        let path = dir.join(format!("{tag}.{extension}"));
        (video_extension_of(&path) == Some(extension)).then_some(path)
    })
}

/// Gives the download at `part` the name it is opened under, from what is in
/// it. `None`, and the file gone, if it is not a video we know.
fn name_video(dir: &Path, tag: &str, part: &Path) -> std::io::Result<Option<PathBuf>> {
    let named = match video_extension_of(part) {
        Some(extension) => {
            let path = dir.join(format!("{tag}.{extension}"));
            std::fs::rename(part, &path).map(|()| Some(path))
        }
        None => Ok(None),
    };
    if !matches!(named, Ok(Some(_))) {
        // Best effort: nothing opens a `.part`, and the next Play writes over it.
        let _ = std::fs::remove_file(part);
    }
    named
}

/// Whether the system opens a file in another app for us. On iPhone and iPad
/// and in the browser `open_with_system` does nothing.
pub const OPENS_OTHER_APPS: bool = !cfg!(any(target_os = "ios", target_family = "wasm"));

/// Copies a video to the private playback folder and opens it in the system player.
/// A second play reuses the same copy.
pub fn play_externally(media: &MediaContent, cx: &mut App) {
    let source = media.source.clone();
    let ui = cx.default_global::<MediaUi>();
    if matches!(ui.plays.get(&source), Some(PlayState::Opening)) {
        return;
    }
    ui.plays.insert(source.clone(), PlayState::Opening);
    cx.refresh_windows();
    let core = AppState::global(cx).read(cx).core().clone();
    let playback_dir = video_playback_dir(&core.data_dir());
    cx.spawn(async move |cx| {
        let result: anyhow::Result<Option<PathBuf>> = async {
            prepare_playback_dir(&playback_dir)?;
            // Not named after the URL alone: a plain message with the URL of
            // an encrypted video must not choose what is opened for that one.
            let tag = source.cache_name()?;
            if let Some(path) = ready_video(&playback_dir, &tag) {
                return Ok(Some(path));
            }
            // What it is called depends on what is in it, so it is downloaded
            // under a neutral name first. Streamed to disk (#640), and from
            // the media cache when the video played inside Diddy before.
            let part = playback_dir.join(format!("{tag}.part"));
            core.save_media(&source, part.clone()).await?;
            // Marked before it gets the name it is opened under; the mark
            // moves with a rename.
            let downloaded = part.clone();
            cx.background_spawn(async move { mark_from_internet(&downloaded) })
                .await;
            Ok(name_video(&playback_dir, &tag, &part)?)
        }
        .await;
        cx.update(|cx| {
            let ui = cx.default_global::<MediaUi>();
            match result {
                Ok(Some(path)) => {
                    ui.plays.remove(&source);
                    cx.open_with_system(&path);
                }
                Ok(None) => {
                    let text = diddy_i18n::t!(
                        "This file is not a video Diddy knows. You can save it instead."
                    );
                    ui.plays
                        .insert(source.clone(), PlayState::Failed(text.to_owned()));
                }
                Err(err) => {
                    tracing::warn!("opening a video failed: {err:#}");
                    ui.plays
                        .insert(source.clone(), PlayState::Failed(format!("{err:#}")));
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    const MP4: &[u8] = b"\0\0\0\x18ftypisom\0\0\x02\0";

    #[test]
    fn external_video_reuses_private_playback_dir() {
        let data = tempfile::tempdir().unwrap();
        let dir = video_playback_dir(data.path());
        prepare_playback_dir(&dir).unwrap();
        let tag = "0123456789abcdef".to_owned();
        assert_eq!(ready_video(&dir, &tag), None);
        let part = dir.join(format!("{tag}.part"));
        std::fs::write(&part, MP4).unwrap();
        let named = name_video(&dir, &tag, &part).unwrap();
        assert_eq!(named, Some(dir.join(format!("{tag}.mp4"))));
        assert!(!part.exists());
        assert_eq!(ready_video(&dir, &tag), named);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn a_download_that_is_no_video_is_refused_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let tag = "0123456789abcdef".to_owned();
        let part = dir.path().join(format!("{tag}.part"));
        for content in [&b"@echo off"[..], b"MZ\x90\0", b"#!/bin/sh\n", b""] {
            std::fs::write(&part, content).unwrap();
            assert_eq!(name_video(dir.path(), &tag, &part).unwrap(), None);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn leftovers_that_are_not_what_their_name_says_are_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let tag = "0123456789abcdef".to_owned();
        // What an older Diddy wrote: the sender's name behind the tag.
        for name in [format!("{tag}-holiday.bat"), format!("{tag}-holiday.mp4")] {
            std::fs::write(dir.path().join(name), MP4).unwrap();
        }
        std::fs::write(dir.path().join(format!("{tag}.bat")), MP4).unwrap();
        std::fs::write(dir.path().join(format!("{tag}.mp4")), b"@echo off").unwrap();
        std::fs::write(dir.path().join(format!("{tag}.webm")), MP4).unwrap();
        std::fs::write(dir.path().join(format!("{tag}.part")), MP4).unwrap();
        assert_eq!(ready_video(dir.path(), &tag), None);
    }

    #[cfg(unix)]
    #[test]
    fn external_video_rejects_a_symlinked_playback_directory() {
        let base = tempfile::tempdir().unwrap();
        let outside = base.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let dir = video_playback_dir(base.path());
        std::os::unix::fs::symlink(&outside, &dir).unwrap();
        assert!(prepare_playback_dir(&dir).is_err());
    }
}
