//! Images from the homeserver (avatars, thumbnails) for GPUI elements.
//!
//! The core caches the bytes; this finds the decoded picture per URI and size,
//! so a render pass never asks the core twice, and redraws the views that
//! waited for an image once it arrives ([`crate::waiting`]).
//!
//! Requested sizes round up to the core's thumbnail buckets
//! ([`diddy_core::media::rounded_thumbnail_size`]), so pictures drawn at sizes
//! the core fetches the same way share one entry and one decoded image. How
//! long a picture stays is up to [`crate::media_budget`] (#594).
//!
//! Until a picture is there in the size asked for, one of another size stands
//! in ([`stand_in`]): the one in the list, for the card that opens from it.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, AppContext as _, EntityId, Global, ImageFormat, RenderImage};

use crate::animations::{self, Moving, Reel};
use crate::media_budget;
use crate::picture_retry;
use crate::picture_retry_model::Outcome;
use crate::state::AppState;
use crate::waiting::{self, Waiting};

/// A picture by its `mxc://` URI and the size it was fetched at.
pub type Key = (String, Variant);

enum Entry {
    Loading,
    Ready(Arc<RenderImage>),
    /// No picture we can read; the initials stay. One that did not come is
    /// asked for again ([`picture_retry`]).
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Variant {
    /// A square picture fetched at this many physical pixels.
    Square(u32),
    /// Scaled down with its own aspect ratio to this many physical pixels.
    Whole(u32),
    /// The same for profile banners.
    Banner,
}

/// The banner fetch dimensions, physical pixels.
const BANNER_SIZE: (u32, u32) = (800, 600);

/// The physical size to fetch for `size` logical pixels: twice it so HiDPI
/// screens stay sharp, rounded the way the core rounds the request
/// ([`diddy_core::media::rounded_thumbnail_size`]). Keying the cache by
/// what the core fetches avoids storing identical bytes for similar sizes.
fn fetch_pixels(size: u32) -> u32 {
    diddy_core::media::rounded_thumbnail_size(size.saturating_mul(2))
}

/// The sizes in which a picture of `pixels` may be there already, the best
/// first: its own, the next bigger ones, which lose nothing, then the smaller.
fn nearest_first(pixels: u32) -> impl Iterator<Item = u32> {
    let sizes = diddy_core::media::THUMBNAIL_SIZES;
    let bigger = sizes.into_iter().filter(move |size| *size >= pixels);
    let smaller = sizes.into_iter().rev().filter(move |size| *size < pixels);
    bigger.chain(smaller)
}

#[derive(Default)]
struct ImageCache {
    entries: HashMap<Key, Entry>,
    waiting: Waiting<Key>,
}

impl Global for ImageCache {}

/// The thumbnail of `mxc_uri` at `size` logical pixels: while it loads the one
/// of another size, or `None` if there is none or if it failed. Asks for twice
/// the size so HiDPI screens stay sharp, rounded by [`fetch_pixels`], and
/// shares it with the other sizes rounding to the same fetch.
///
/// `view` is the view drawing it (`window.current_view()`, or
/// `cx.entity_id()` in a view's own render), redrawn once it arrives; `None`
/// redraws every window.
pub fn thumbnail(
    mxc_uri: &str,
    size: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    load(mxc_uri, Variant::Square(fetch_pixels(size)), view, cx)
}

/// [`thumbnail`], moving if the picture is a GIF or animated WebP: the frame
/// to show now. Until it loads, reuse what is there: the picture moving in
/// another size, else a still thumbnail. Only request a new still on failure so
/// startup does not fetch every avatar twice.
///
/// Many servers answer with a still picture whatever the file is. Then that is
/// shown, and the file itself once it turns out to move.
pub fn animated_thumbnail(
    mxc_uri: &str,
    size: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let pixels = fetch_pixels(size);
    let still = Variant::Square(pixels);
    let scaled = Reel::Avatar(mxc_uri.to_owned(), pixels);
    match animations::moving(&scaled, pixels, view, cx) {
        Moving::Ready(frame) if animations::is_film(&scaled, cx) => return Some(frame),
        Moving::Ready(frame) => {
            return animations::original(mxc_uri, pixels, view, cx).or(Some(frame));
        }
        Moving::Loading => {}
        Moving::Failed => {
            return load(mxc_uri, still, view, cx)
                .or_else(|| moving_stand_in(mxc_uri, pixels, view, cx));
        }
    }
    let known = cx
        .default_global::<ImageCache>()
        .entries
        .contains_key(&(mxc_uri.to_owned(), still));
    moving_stand_in(mxc_uri, pixels, view, cx).or_else(|| {
        if known {
            load(mxc_uri, still, view, cx)
        } else {
            stand_in(mxc_uri, still, view, cx)
        }
    })
}

/// The picture of a custom emoji or sticker at `size` logical pixels: all of it,
/// as wide ones are not cropped, and moving if the file does.
pub fn emoticon(
    mxc_uri: &str,
    size: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let pixels = fetch_pixels(size);
    animations::emoticon(mxc_uri, pixels, view, cx)
        .or_else(|| load(mxc_uri, Variant::Whole(pixels), view, cx))
}

/// The profile banner at `mxc_uri`, or `None` while it loads or if it
/// failed. `view` as for [`thumbnail`].
pub fn banner(mxc_uri: &str, view: Option<EntityId>, cx: &mut App) -> Option<Arc<RenderImage>> {
    load(mxc_uri, Variant::Banner, view, cx)
}

/// The frame to show now of a [`banner`] that moves. Servers scale a GIF down to
/// its first frame, so it takes the file itself: `None` until that is there and
/// for a picture that stands still.
pub fn moving_banner(
    mxc_uri: &str,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let film = Reel::Banner(mxc_uri.to_owned());
    match animations::moving(&film, BANNER_SIZE.0, view, cx) {
        Moving::Ready(frame) => Some(frame),
        Moving::Loading | Moving::Failed => None,
    }
}

/// The same picture, standing still, in the nearest size that is decoded. Loads
/// nothing. What stands in counts as drawn, or its memory could be freed while
/// it is on screen.
fn stand_in(
    mxc_uri: &str,
    variant: Variant,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let (pixels, cropped) = match variant {
        Variant::Square(pixels) => (pixels, true),
        Variant::Whole(pixels) => (pixels, false),
        // There is just the one size.
        Variant::Banner => return None,
    };
    nearest_first(pixels).find_map(|size| {
        let mut other = Variant::Whole(size);
        if cropped {
            other = Variant::Square(size);
            // An avatar that was asked for as one that may move, and does not.
            let still = Reel::Avatar(mxc_uri.to_owned(), size);
            if let Some(frame) = animations::loaded(&still, false, view, cx) {
                return Some(frame);
            }
        }
        let key = (mxc_uri.to_owned(), other);
        let cache = cx.default_global::<ImageCache>();
        let Some(Entry::Ready(image)) = cache.entries.get(&key) else {
            return None;
        };
        let image = image.clone();
        media_budget::draw(&media_budget::Key::Thumbnail(key), view, cx);
        Some(image)
    })
}

/// [`stand_in`] for an avatar that moves: the frame to show now.
fn moving_stand_in(
    mxc_uri: &str,
    pixels: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    nearest_first(pixels).find_map(|size| {
        let scaled = Reel::Avatar(mxc_uri.to_owned(), size);
        let original = Reel::Original(mxc_uri.to_owned(), size);
        animations::loaded(&scaled, true, view, cx)
            .or_else(|| animations::loaded(&original, true, view, cx))
    })
}

/// The picture, or what stands in for it while it loads.
fn load(
    mxc_uri: &str,
    variant: Variant,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let key = (mxc_uri.to_owned(), variant);
    let picture = media_budget::Key::Thumbnail(key.clone());
    media_budget::draw(&picture, view, cx);
    let cache = cx.default_global::<ImageCache>();
    match cache.entries.get(&key) {
        Some(Entry::Ready(image)) => return Some(image.clone()),
        Some(Entry::Failed) => return None,
        Some(Entry::Loading) => {
            cache.waiting.wait(key, view);
            return stand_in(mxc_uri, variant, view, cx);
        }
        None => {}
    }
    if !picture_retry::may_load(&picture, view, cx) {
        return stand_in(mxc_uri, variant, view, cx);
    }
    let cache = cx.default_global::<ImageCache>();
    cache.entries.insert(key.clone(), Entry::Loading);
    cache.waiting.wait(key.clone(), view);

    let core = AppState::global(cx).read(cx).core();
    let (request, side) = match variant {
        Variant::Square(pixels) => (core.fetch_thumbnail(key.0.clone(), pixels, pixels), pixels),
        Variant::Whole(pixels) => (
            core.fetch_scaled_thumbnail(key.0.clone(), pixels, pixels),
            pixels,
        ),
        Variant::Banner => (
            core.fetch_scaled_thumbnail(key.0.clone(), BANNER_SIZE.0, BANNER_SIZE.1),
            BANNER_SIZE.0,
        ),
    };
    cx.spawn(async move |cx| {
        // Whatever the server sent: one frame, no bigger than asked for.
        let decoded = match request.await {
            Ok(bytes) => Some(
                cx.background_spawn(async move { crate::preview_shrink::decode(&bytes, side) })
                    .await,
            ),
            Err(err) => {
                tracing::debug!("loading {} failed: {err:#}", key.0);
                None
            }
        };
        cx.update(|cx| {
            let outcome = Outcome::of(decoded);
            picture_retry::loaded(&picture, &outcome, cx);
            let cache = cx.default_global::<ImageCache>();
            let redraw = cache.waiting.arrived(&key);
            match outcome {
                Outcome::Ready(frame) => {
                    let image = Arc::new(RenderImage::new(vec![frame]));
                    cache.entries.insert(key, Entry::Ready(image.clone()));
                    media_budget::ready(picture, vec![image], 0, cx);
                }
                Outcome::Broken => {
                    cache.entries.insert(key, Entry::Failed);
                }
                Outcome::Missing => {
                    cache.entries.remove(&key);
                }
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    stand_in(mxc_uri, variant, view, cx)
}

/// `image` is the first frame of a moving picture. It stays when the others have
/// made way, so that a list one comes back to has its pictures at once.
pub(crate) fn keep_still(mxc_uri: &str, pixels: u32, image: Arc<RenderImage>, cx: &mut App) {
    let key = (mxc_uri.to_owned(), Variant::Square(pixels));
    let entries = &mut cx.default_global::<ImageCache>().entries;
    if matches!(entries.get(&key), None | Some(Entry::Failed)) {
        entries.insert(key.clone(), Entry::Ready(image.clone()));
        media_budget::ready(media_budget::Key::Thumbnail(key), vec![image], 0, cx);
    }
}

pub(crate) fn evict(key: &Key, cx: &mut App) {
    cx.default_global::<ImageCache>().entries.remove(key);
}

/// Thumbnails are whatever the server produced, so trust the bytes rather
/// than a content type we do not get.
pub(crate) fn sniff_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else if bytes.starts_with(b"BM") {
        Some(ImageFormat::Bmp)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_common_thumbnail_formats() {
        assert_eq!(
            sniff_format(b"\x89PNG\r\n\x1a\n...."),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            sniff_format(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(sniff_format(b"GIF89a.."), Some(ImageFormat::Gif));
        assert_eq!(
            sniff_format(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageFormat::Webp)
        );
        assert_eq!(sniff_format(b"<svg"), None);
        assert_eq!(sniff_format(b""), None);
    }

    #[test]
    fn the_nearest_size_stands_in_a_bigger_one_first() {
        let order = |pixels| nearest_first(pixels).collect::<Vec<_>>();
        assert_eq!(order(32), [32, 64, 96, 128, 256]);
        assert_eq!(order(96), [96, 128, 256, 64, 32]);
        assert_eq!(order(256), [256, 128, 96, 64, 32]);
        // Every size that is ever fetched can stand in for every other.
        for pixels in diddy_core::media::THUMBNAIL_SIZES {
            assert_eq!(fetch_pixels(pixels / 2), pixels);
            assert_eq!(order(pixels).len(), 5);
        }
    }

    #[test]
    fn fetch_sizes_are_the_sizes_the_core_fetches() {
        assert_eq!(fetch_pixels(16), 32);
        assert_eq!(fetch_pixels(20), 64);
        assert_eq!(fetch_pixels(32), 64);
        assert_eq!(fetch_pixels(33), 96);
        assert_eq!(fetch_pixels(48), 96);
        assert_eq!(fetch_pixels(64), 128);
        assert_eq!(fetch_pixels(80), 256);
        // Sizes the core fetches the same way share one entry, which is the
        // point: the same bytes are never decoded twice.
        assert_eq!(fetch_pixels(20), fetch_pixels(24));
        assert_eq!(fetch_pixels(80), fetch_pixels(128));
        // Every size the UI asks for is one the core passes on unchanged,
        // so the cache key says what was actually fetched.
        for size in 0..=1024 {
            let pixels = fetch_pixels(size);
            assert_eq!(
                diddy_core::media::rounded_thumbnail_size(pixels),
                pixels,
                "{size}"
            );
        }
        // Nothing overflows.
        assert_eq!(fetch_pixels(u32::MAX), 256);
    }
}
