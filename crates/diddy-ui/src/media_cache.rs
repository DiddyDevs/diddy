//! Decoded pictures of timeline media, blurhash placeholders and the state of
//! "Save" downloads.
//!
//! The core caches downloaded bytes. Inline previews share a decoded pixel
//! budget with animations ([`crate::media_budget`]). Full-size images load
//! separately. Each result redraws the views waiting for it ([`crate::waiting`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use diddy_core::{FetchFormat, MediaContent, MediaPreview, MediaSourceRef};
use gpui::{App, AppContext as _, EntityId, Global, Image, RenderImage};
use image::{Frame, RgbaImage};

use crate::download_mark::mark_from_internet;
use crate::images::encoded_image;
use crate::media_budget::{self, Key, Source};
use crate::media_model::{
    VIDEO_EXTENSIONS, VIDEO_HEAD_BYTES, blurhash_rgba, playback_tag, safe_file_name,
    video_container,
};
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

/// A picture that may move, all its frames decoded.
enum Moving {
    Ready {
        source: Arc<RenderImage>,
        bytes: usize,
        last_used: Instant,
    },
    /// Not retried this session.
    Failed,
}

/// Maximum moving decorations (nameplates/effects) kept in GPU/RAM at once,
/// bounded by both entry count and decoded pixel bytes so animated PNGs cannot
/// accumulate gigabytes of frame buffers.
const MAX_MOVING: usize = 32;
const MAX_MOVING_BYTES: usize = 64 * 1024 * 1024;
/// Recently painted decorations stay resident so visible rows never evict each
/// other into continuous reload loops.
/// The most one moving picture's frames may take: well under
/// [`MAX_MOVING_BYTES`], so one picture does not push out all the others.
const MOVING_FRAME_BUDGET: usize = 24 * 1024 * 1024;
const MOVING_PROTECT_WINDOW: Duration = Duration::from_secs(2);
/// Maximum blurhash stand-ins kept in GPU atlas at once; unbounded blurhashes
/// can permanently pin 4 MiB GPU atlas pages.
const MAX_BLURS: usize = 128;

#[derive(Default)]
struct MediaUi {
    images: HashMap<Source, Entry<Image>>,
    images_waiting: Waiting<Source>,
    previews: HashMap<Source, Entry<RenderImage>>,
    previews_waiting: Waiting<Source>,
    /// Completed moving decorations (nameplates/effects), bounded by count and
    /// decoded bytes.
    moving: HashMap<MediaSourceRef, Moving>,
    moving_order: VecDeque<MediaSourceRef>,
    moving_bytes: usize,
    moving_loading: HashSet<MediaSourceRef>,
    moving_waiting: Waiting<MediaSourceRef>,
    /// Bounded LRU of decoded blurhash placeholders.
    blurs: HashMap<(String, u32, u32), Option<Arc<RenderImage>>>,
    blur_order: VecDeque<(String, u32, u32)>,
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
            .extract_if(|_, entry| matches!(entry, Entry::Ready(_) | Entry::Failed))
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
            Ok(bytes) => match cx
                .background_spawn(async move { encoded_image(bytes) })
                .await
            {
                Some(image) => Entry::Ready(Arc::new(image)),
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
    preview: &MediaPreview,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let key = (preview.source.clone(), preview.format);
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
        .fetch_preview(preview.clone());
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
/// if it failed. Its frames (one for a still picture) are decoded in the
/// background. `view` as for [`image`].
pub fn moving_image(
    source: &MediaSourceRef,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let ui = cx.default_global::<MediaUi>();
    let now = Instant::now();
    match ui.moving.get_mut(source) {
        Some(Moving::Ready {
            source: image,
            last_used,
            ..
        }) => {
            *last_used = now;
            let image = image.clone();
            touch_moving(&mut ui.moving_order, source);
            return Some(image);
        }
        Some(Moving::Failed) => return None,
        None => {}
    }
    if ui.moving_loading.contains(source) {
        ui.moving_waiting.wait(source.clone(), view);
        return None;
    }
    ui.moving_loading.insert(source.clone());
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
                None
            }
        };
        let now = Instant::now();
        let (entry, incoming_bytes) = match decoded {
            Some(frames) => {
                let bytes: usize = frames.iter().map(|frame| frame.buffer().len()).sum();
                (
                    Moving::Ready {
                        source: Arc::new(RenderImage::new(frames)),
                        bytes,
                        last_used: now,
                    },
                    bytes,
                )
            }
            None => (Moving::Failed, 0),
        };
        cx.update(|cx| {
            let (redraw, evicted) = {
                let ui = cx.default_global::<MediaUi>();
                ui.moving_loading.remove(&source);
                let redraw = ui.moving_waiting.arrived(&source);
                let mut evicted = evict_moving(
                    &mut ui.moving,
                    &mut ui.moving_order,
                    &mut ui.moving_bytes,
                    incoming_bytes,
                    now,
                );
                if let Some(Moving::Ready {
                    source: old, bytes, ..
                }) = ui.moving.insert(source.clone(), entry)
                {
                    ui.moving_bytes = ui.moving_bytes.saturating_sub(bytes);
                    evicted.push(old);
                }
                ui.moving_bytes = ui.moving_bytes.saturating_add(incoming_bytes);
                touch_moving(&mut ui.moving_order, &source);
                (redraw, evicted)
            };
            for old in evicted {
                cx.drop_image(old, None);
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

/// Whether the whole file of `source` could not be loaded or is not a
/// picture to play, so the caller should show a still instead.
pub fn moving_failed(source: &MediaSourceRef, cx: &mut App) -> bool {
    matches!(
        cx.default_global::<MediaUi>().moving.get(source),
        Some(Moving::Failed)
    )
}

fn touch_moving(order: &mut VecDeque<MediaSourceRef>, key: &MediaSourceRef) {
    if let Some(pos) = order.iter().position(|existing| existing == key) {
        order.remove(pos);
    }
    order.push_back(key.clone());
}

fn evict_moving(
    entries: &mut HashMap<MediaSourceRef, Moving>,
    order: &mut VecDeque<MediaSourceRef>,
    total_bytes: &mut usize,
    incoming_bytes: usize,
    now: Instant,
) -> Vec<Arc<RenderImage>> {
    let mut evicted = Vec::new();
    let mut scanned = 0usize;
    let max_scan = order.len();
    while (entries.len() >= MAX_MOVING
        || total_bytes.saturating_add(incoming_bytes) > MAX_MOVING_BYTES)
        && scanned < max_scan
    {
        let Some(candidate) = order.pop_front() else {
            break;
        };
        scanned += 1;
        if matches!(
            entries.get(&candidate),
            Some(Moving::Ready { last_used, .. })
                if now.saturating_duration_since(*last_used) < MOVING_PROTECT_WINDOW
        ) {
            order.push_back(candidate);
            continue;
        }
        if let Some(Moving::Ready { source, bytes, .. }) = entries.remove(&candidate) {
            *total_bytes = total_bytes.saturating_sub(bytes);
            evicted.push(source);
        }
    }
    evicted
}

/// Every frame of a picture that may move, or the one of a still picture,
/// ready to paint. `None` for what is no picture, or an animation too big to
/// play: the caller shows a still instead.
fn decode_moving(bytes: &[u8]) -> Option<Vec<Frame>> {
    if let Some(frames) = crate::animations::decode_frames(bytes, MOVING_FRAME_BUDGET) {
        return Some(frames);
    }
    if diddy_core::image_limits::measure(bytes).is_some_and(|picture| picture.frames > 1) {
        return None;
    }
    crate::preview_shrink::decode(bytes).map(|frame| vec![frame])
}

/// Puts a picture that was decoded on the way to something else where
/// [`preview`] finds it, `None` if it cannot be read. Views that wait for
/// it already get it from their own request.
pub(crate) fn store_preview(key: Source, frame: Option<Frame>, cx: &mut App) {
    let ui = cx.default_global::<MediaUi>();
    if ui.previews.contains_key(&key) {
        return;
    }
    let Some(frame) = frame else {
        ui.previews.insert(key, Entry::Failed);
        return;
    };
    let bytes = frame.buffer().as_raw().len();
    let image = Arc::new(RenderImage::new(vec![frame]));
    ui.previews.insert(key.clone(), Entry::Ready(image));
    media_budget::ready(Key::Preview(key), bytes, cx);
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
        // Streamed to disk (#640): a big video is never held in memory.
        let result = core.save_media(&source, path.clone()).await;
        let state = match result {
            Ok(()) => {
                let saved = path.clone();
                cx.background_spawn(async move { mark_from_internet(&saved) })
                    .await;
                SaveState::Saved(path)
            }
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

const PLAYBACK_DIR_NAME: &str = "video-playback";

/// App-private folder for decrypted files handed to an external player.
/// Kept in the account's data directory instead of the shared system temp
/// directory, so it can be reused safely and does not accumulate new copies
/// on every play.
fn video_playback_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(PLAYBACK_DIR_NAME)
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

/// Opens a video in the system's video player: copies it (decrypting if
/// needed) into the account's private playback folder, reusing the file
/// from the previous play, and hands it over. Diddy cannot play videos
/// itself yet (#211).
pub fn play_externally(media: &MediaContent, cx: &mut App) {
    let source = media.source.clone();
    let ui = cx.default_global::<MediaUi>();
    if matches!(ui.plays.get(&source), Some(PlayState::Opening)) {
        return;
    }
    ui.plays.insert(source.clone(), PlayState::Opening);
    cx.refresh_windows();
    let tag = playback_tag(source.uri());
    let core = AppState::global(cx).read(cx).core().clone();
    let playback_dir = video_playback_dir(&core.data_dir());
    cx.spawn(async move |cx| {
        let result: anyhow::Result<Option<PathBuf>> = async {
            prepare_playback_dir(&playback_dir)?;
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
        let tag = playback_tag("mxc://x/a");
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
        let tag = playback_tag("mxc://x/a");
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
        let tag = playback_tag("mxc://x/a");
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

    #[test]
    fn evict_moving_enforces_byte_budget_while_protecting_recent_draws() {
        let mut entries = HashMap::new();
        let mut order = VecDeque::new();
        let now = Instant::now();
        let stale = now - MOVING_PROTECT_WINDOW - Duration::from_secs(1);

        let a = MediaSourceRef::Plain("mxc://example/a".into());
        let b = MediaSourceRef::Plain("mxc://example/b".into());
        let dummy = || {
            let pixel = RgbaImage::from_pixel(1, 1, image::Rgba([0; 4]));
            Arc::new(RenderImage::new(vec![Frame::new(pixel)]))
        };

        entries.insert(
            a.clone(),
            Moving::Ready {
                source: dummy(),
                bytes: 40 * 1024 * 1024,
                last_used: stale,
            },
        );
        order.push_back(a.clone());
        entries.insert(
            b.clone(),
            Moving::Ready {
                source: dummy(),
                bytes: 40 * 1024 * 1024,
                last_used: now,
            },
        );
        order.push_back(b.clone());
        let mut total = 80 * 1024 * 1024;

        let evicted = evict_moving(&mut entries, &mut order, &mut total, 30 * 1024 * 1024, now);
        assert_eq!(evicted.len(), 1);
        assert!(!entries.contains_key(&a));
        assert!(entries.contains_key(&b));
        assert_eq!(total, 40 * 1024 * 1024);
    }
}
