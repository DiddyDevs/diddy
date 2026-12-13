//! Decoded pictures of timeline media, blurhash placeholders and the state of
//! "Save" downloads.
//!
//! The core caches downloaded bytes. Inline previews share a decoded pixel
//! budget with animations ([`crate::media_budget`]). Full-size images load
//! separately. Each result redraws the views waiting for it ([`crate::waiting`]).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use diddy_core::{FetchFormat, MediaContent, MediaSourceRef};
use gpui::{App, AppContext as _, EntityId, Global, Image, ImageFormat, ImageSource, RenderImage};
use image::{Frame, RgbaImage};

use crate::images::sniff_format;
use crate::media_budget::{self, Key, Source};
use crate::media_model::{blurhash_rgba, playback_file_name, safe_file_name};
use crate::state::AppState;
use crate::waiting::{self, Waiting};

/// Full-size pictures kept at once; older ones are reloaded from the core's
/// byte cache on demand.
const MAX_IMAGES: usize = 200;

enum Entry<T> {
    Loading,
    Ready(Arc<T>),
    /// Not retried this session.
    Failed,
}

/// What happened to the last "Save" of a file.
#[derive(Clone, Debug)]
pub enum SaveState {
    Saving,
    Saved(PathBuf),
    Failed(String),
}

/// A video being fetched for the system's player, or why that failed.
#[derive(Clone, Debug)]
pub enum PlayState {
    Opening,
    Failed(String),
}

/// A picture that may move: what GPUI decodes itself, or the frames of an
/// animated PNG, which it would show still.
enum Moving {
    Loading,
    Ready(ImageSource),
    /// Not retried this session.
    Failed,
}

/// What the background decoding of a moving picture found.
enum Decoded {
    Frames(Vec<Frame>),
    Bytes(ImageFormat, Vec<u8>),
    Unknown,
}

#[derive(Default)]
struct MediaUi {
    images: HashMap<Source, Entry<Image>>,
    images_waiting: Waiting<Source>,
    previews: HashMap<Source, Entry<RenderImage>>,
    previews_waiting: Waiting<Source>,
    /// Few and small (nameplates), so kept for the session.
    moving: HashMap<MediaSourceRef, Moving>,
    moving_waiting: Waiting<MediaSourceRef>,
    blurs: HashMap<(String, u32, u32), Option<Arc<RenderImage>>>,
    saves: HashMap<MediaSourceRef, SaveState>,
    plays: HashMap<MediaSourceRef, PlayState>,
    /// Spoilers clicked open this session, by message and source.
    revealed: HashSet<String>,
}

impl Global for MediaUi {}

/// The decoded picture, or `None` while it loads or if it failed.
///
/// `view` is the view drawing it (`window.current_view()`, or
/// `cx.entity_id()` in a view's own render), redrawn once it arrives; `None`
/// redraws every window.
pub fn image(
    source: &MediaSourceRef,
    format: FetchFormat,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<Image>> {
    let key = (source.clone(), format);
    let ui = cx.default_global::<MediaUi>();
    match ui.images.get(&key) {
        Some(Entry::Ready(image)) => return Some(image.clone()),
        Some(Entry::Failed) => return None,
        Some(Entry::Loading) => {
            ui.images_waiting.wait(key, view);
            return None;
        }
        None => {}
    }
    ui.images_waiting.wait(key.clone(), view);
    let evicted: Vec<_> = if ui.images.len() >= MAX_IMAGES {
        ui.images
            .extract_if(|_, entry| matches!(entry, Entry::Ready(_)))
            .collect()
    } else {
        Vec::new()
    };
    ui.images.insert(key.clone(), Entry::Loading);
    // GPUI keeps the decoded pixels until told otherwise.
    for (_, entry) in evicted {
        if let Entry::Ready(image) = entry {
            image.release_asset(cx);
        }
    }

    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), format);
    cx.spawn(async move |cx| {
        let entry = match request.await {
            Ok(bytes) => match sniff_format(&bytes) {
                Some(format) => Entry::Ready(Arc::new(Image::from_bytes(format, bytes.to_vec()))),
                None => Entry::Failed,
            },
            Err(err) => {
                tracing::debug!("loading {} failed: {err:#}", key.0.uri());
                Entry::Failed
            }
        };
        cx.update(|cx| {
            if let Entry::Ready(image) = &entry {
                image.claim_asset(cx);
            }
            let ui = cx.default_global::<MediaUi>();
            let redraw = ui.images_waiting.arrived(&key);
            ui.images.insert(key, entry);
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

/// Keep the final pixels directly so GPUI cannot decode a second copy or
/// turn a still fallback into an unbounded multi-frame GIF.
pub fn preview(
    source: &MediaSourceRef,
    format: FetchFormat,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let key = (source.clone(), format);
    media_budget::draw(Key::Preview(key.clone()), view, cx);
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
    ui.previews_waiting.wait(key.clone(), view);
    ui.previews.insert(key.clone(), Entry::Loading);
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), format);
    cx.spawn(async move |cx| {
        let result = request.await;
        let decoder = crate::media_decoder::Decoder::acquire().await;
        if cx.update(|cx| {
            if !media_budget::scrolled_past(&Key::Preview(key.clone()), view, cx) {
                return false;
            }
            let cache = cx.default_global::<MediaUi>();
            cache.previews.remove(&key);
            cache.previews_waiting.arrived(&key);
            true
        }) {
            return;
        }
        let frame = match (result, decoder) {
            (Ok(bytes), Some(worker)) => {
                worker
                    .run(move || crate::preview_shrink::decode(&bytes))
                    .await
            }
            (Ok(_), None) => None,
            (Err(err), _) => {
                tracing::debug!("loading preview failed: {err:#}");
                None
            }
        };
        cx.update(|cx| {
            let ui = cx.default_global::<MediaUi>();
            let redraw = ui.previews_waiting.arrived(&key);
            if let Some(frame) = frame {
                let bytes = frame.buffer().as_raw().len();
                let image = Arc::new(RenderImage::new(vec![frame]));
                ui.previews.insert(key.clone(), Entry::Ready(image));
                media_budget::ready(Key::Preview(key), bytes, cx);
            } else {
                ui.previews.insert(key, Entry::Failed);
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

pub(crate) fn evict_preview(source: Source, cx: &mut App) {
    if let Some(Entry::Ready(image)) = cx.default_global::<MediaUi>().previews.remove(&source) {
        cx.drop_image(image, None);
    }
}

/// The whole file of a picture that may move, or `None` while it loads or
/// if it failed. GIF and WebP play as GPUI decodes them; an animated PNG is
/// split into its frames here (`crate::apng`) so it plays too. `view` as
/// for [`image`].
pub fn moving_image(
    source: &MediaSourceRef,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<ImageSource> {
    let ui = cx.default_global::<MediaUi>();
    match ui.moving.get(source) {
        Some(Moving::Ready(image)) => return Some(image.clone()),
        Some(Moving::Failed) => return None,
        Some(Moving::Loading) => {
            ui.moving_waiting.wait(source.clone(), view);
            return None;
        }
        None => {}
    }
    ui.moving.insert(source.clone(), Moving::Loading);
    ui.moving_waiting.wait(source.clone(), view);

    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), FetchFormat::File);
    let source = source.clone();
    cx.spawn(async move |cx| {
        let decoded = match request.await {
            Ok(bytes) => {
                cx.background_spawn(async move { decode_moving(&bytes) })
                    .await
            }
            Err(err) => {
                tracing::debug!("loading {} failed: {err:#}", source.uri());
                Decoded::Unknown
            }
        };
        let entry = match decoded {
            Decoded::Frames(frames) => {
                Moving::Ready(ImageSource::Render(Arc::new(RenderImage::new(frames))))
            }
            Decoded::Bytes(format, bytes) => Moving::Ready(ImageSource::Image(Arc::new(
                Image::from_bytes(format, bytes),
            ))),
            Decoded::Unknown => Moving::Failed,
        };
        cx.update(|cx| {
            let ui = cx.default_global::<MediaUi>();
            let redraw = ui.moving_waiting.arrived(&source);
            ui.moving.insert(source, entry);
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

fn decode_moving(bytes: &[u8]) -> Decoded {
    match sniff_format(bytes) {
        Some(ImageFormat::Png) => match crate::apng::frames(bytes, crate::apng::MAX_FRAME_BYTES) {
            Some(frames) => Decoded::Frames(frames),
            None => Decoded::Bytes(ImageFormat::Png, bytes.to_vec()),
        },
        Some(format) => Decoded::Bytes(format, bytes.to_vec()),
        None => Decoded::Unknown,
    }
}

/// Whether loading the picture failed for good, e.g. because it is an SVG.
pub fn failed(source: &MediaSourceRef, format: FetchFormat, cx: &mut App) -> bool {
    let ui = cx.default_global::<MediaUi>();
    let key = (source.clone(), format);
    matches!(ui.images.get(&key), Some(Entry::Failed))
        || matches!(ui.previews.get(&key), Some(Entry::Failed))
}

/// A blurred stand-in for a picture, decoded once per hash and box size.
pub fn blurhash_image(hash: &str, size: (f32, f32), cx: &mut App) -> Option<Arc<RenderImage>> {
    // The blur is smooth, so a few dozen pixels per side are plenty.
    let width = 32;
    let height = ((width as f32 * size.1 / size.0.max(1.)).round() as u32).clamp(8, 64);
    let key = (hash.to_owned(), width, height);
    if let Some(cached) = cx.default_global::<MediaUi>().blurs.get(&key) {
        return cached.clone();
    }
    let image = blurhash_rgba(hash, width, height).and_then(|mut rgba| {
        // GPUI paints BGRA.
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let buffer = RgbaImage::from_raw(width, height, rgba)?;
        Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
    });
    cx.default_global::<MediaUi>()
        .blurs
        .insert(key, image.clone());
    image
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

/// Asks where to save the file, downloads it (decrypting if needed) and
/// writes it there. Progress and errors show up on the file's card.
pub fn save(media: &MediaContent, cx: &mut App) {
    let source = media.source.clone();
    if matches!(
        cx.default_global::<MediaUi>().saves.get(&source),
        Some(SaveState::Saving)
    ) {
        return;
    }
    let name = safe_file_name(&media.filename);
    let directory = diddy_core::default_download_dir();
    let prompt = cx.prompt_for_new_path(&directory, Some(&name));
    // Downloaded only once the user has picked a place, so cancelling is free.
    let core = AppState::global(cx).read(cx).core().clone();
    set_save_state(&source, SaveState::Saving, cx);
    cx.spawn(async move |cx| {
        let path = match prompt.await {
            Ok(Ok(Some(path))) => path,
            Ok(Ok(None)) => {
                // Cancelled: forget the attempt.
                cx.update(|cx| {
                    cx.default_global::<MediaUi>().saves.remove(&source);
                    cx.refresh_windows();
                });
                return;
            }
            Ok(Err(err)) => {
                cx.update(|cx| set_save_state(&source, SaveState::Failed(format!("{err:#}")), cx));
                return;
            }
            Err(_) => {
                cx.update(|cx| {
                    cx.default_global::<MediaUi>().saves.remove(&source);
                });
                return;
            }
        };
        let result = async {
            let bytes = core
                .fetch_media_source(source.clone(), FetchFormat::File)
                .await?;
            let target = path.clone();
            cx.background_spawn(async move { std::fs::write(&target, bytes.as_slice()) })
                .await?;
            anyhow::Ok(())
        }
        .await;
        let state = match result {
            Ok(()) => SaveState::Saved(path),
            Err(err) => {
                tracing::warn!("saving a file failed: {err:#}");
                SaveState::Failed(format!("{err:#}"))
            }
        };
        cx.update(|cx| set_save_state(&source, state, cx));
    })
    .detach();
}

pub fn play_state(source: &MediaSourceRef, cx: &mut App) -> Option<PlayState> {
    cx.default_global::<MediaUi>().plays.get(source).cloned()
}

/// Opens a video in the system's video player: downloads it (decrypting if
/// needed) into a folder of the system's temporary directory, once per
/// source, and hands it over. Diddy cannot play videos itself yet (#211).
pub fn play_externally(media: &MediaContent, cx: &mut App) {
    let source = media.source.clone();
    let ui = cx.default_global::<MediaUi>();
    if matches!(ui.plays.get(&source), Some(PlayState::Opening)) {
        return;
    }
    ui.plays.insert(source.clone(), PlayState::Opening);
    cx.refresh_windows();
    let path = std::env::temp_dir()
        .join("diddy-videos")
        .join(playback_file_name(
            source.uri(),
            &media.filename,
            media.mimetype.as_deref(),
        ));
    let core = AppState::global(cx).read(cx).core().clone();
    cx.spawn(async move |cx| {
        let result = async {
            if !path.is_file() {
                let bytes = core
                    .fetch_media_source(source.clone(), FetchFormat::File)
                    .await?;
                let target = path.clone();
                cx.background_spawn(async move {
                    if let Some(dir) = target.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    // Written under another name first, so a half-written
                    // file is never taken for a finished one.
                    let partial = target.with_extension("part");
                    std::fs::write(&partial, bytes.as_slice())?;
                    std::fs::rename(&partial, &target)
                })
                .await?;
            }
            anyhow::Ok(())
        }
        .await;
        cx.update(|cx| {
            let ui = cx.default_global::<MediaUi>();
            match result {
                Ok(()) => {
                    ui.plays.remove(&source);
                    cx.open_with_system(&path);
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
