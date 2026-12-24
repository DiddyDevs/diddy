//! Images from the homeserver (avatars, thumbnails) for GPUI elements.
//!
//! The core caches the bytes; this keeps the decoded `gpui::Image` per URI
//! and size so a render pass never asks the core twice, and redraws the
//! views that waited for an image once it arrives ([`crate::waiting`]).
//!
//! The cache is bounded (#594): requested sizes round up to the core's
//! thumbnail buckets ([`diddy_core::media::rounded_thumbnail_size`]), so
//! pictures drawn at sizes the core fetches the same way share one entry and
//! one decoded image, and past a memory budget the least recently drawn
//! pictures make way for newer ones. An evicted picture also leaves GPUI's
//! asset cache, which holds its decoded pixels, once no other entry shows
//! the same bytes. Each draw updates the recency of visible pictures.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, AppContext as _, EntityId, Global, Image, ImageFormat};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};

use crate::state::AppState;
use crate::waiting::{self, Waiting};

enum Entry {
    Loading,
    Ready(Arc<Image>),
    /// Not retried during this session; the initials stay.
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Variant {
    /// A square picture fetched at this many physical pixels.
    Square(u32),
    /// The same, moving if the picture does.
    AnimatedSquare(u32),
    /// Scaled down with its own aspect ratio, for profile banners.
    Banner,
}

/// The banner fetch dimensions, physical pixels.
const BANNER_SIZE: (u32, u32) = (800, 600);

/// The approximate decoded bytes the cache keeps (#594). Avatars and banners
/// add up while a session runs: scrolling through rooms and opening profiles
/// decodes a picture per person and size seen. Past the budget the least
/// recently drawn pictures make way for newer ones.
/// Banners take 2 MB each and stickers a quarter of one, so with less room
/// than this a few profiles or one page of stickers pushed out the avatars on
/// screen, which then loaded over and over.
const MAX_CACHE_BYTES: usize = 24 * 1024 * 1024;

/// The physical size to fetch for `size` logical pixels: twice it so HiDPI
/// screens stay sharp, rounded the way the core rounds the request
/// ([`diddy_core::media::rounded_thumbnail_size`]). Keying the cache by
/// what the core fetches avoids storing identical bytes for similar sizes.
fn fetch_pixels(size: u32) -> u32 {
    diddy_core::media::rounded_thumbnail_size(size.saturating_mul(2))
}

/// The approximate decoded bytes of a variant, for the cache budget: GPUI
/// keeps decoded pictures as RGBA, eight bits a channel. Animated pictures
/// can be larger; the estimate only orders the eviction.
fn estimated_bytes(variant: &Variant) -> usize {
    let (width, height) = match variant {
        Variant::Square(pixels) | Variant::AnimatedSquare(pixels) => (*pixels, *pixels),
        Variant::Banner => BANNER_SIZE,
    };
    (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4)
}

/// One cached picture: what it is, its share of [`ImageCache::bytes`] and
/// when the last draw found it.
struct Slot {
    entry: Entry,
    bytes: usize,
    last_used: u64,
}

#[derive(Default)]
struct ImageCache {
    entries: HashMap<(String, Variant), Slot>,
    /// Counts draws. The highest value marks the pictures drawn most
    /// recently; eviction drops the lowest.
    clock: u64,
    /// The approximate decoded bytes held by the [`Entry::Ready`] slots.
    bytes: usize,
    waiting: Waiting<(String, Variant)>,
}

impl Global for ImageCache {}

impl ImageCache {
    /// Join an existing still request or reuse its result. Start a new
    /// request only if the server failed to supply an animated thumbnail.
    fn use_still(&self, uri: &str, pixels: u32) -> bool {
        let mut key = (uri.to_owned(), Variant::Square(pixels));
        if self.entries.contains_key(&key) {
            return true;
        }
        key.1 = Variant::AnimatedSquare(pixels);
        matches!(
            self.entries.get(&key).map(|slot| &slot.entry),
            Some(Entry::Failed)
        )
    }

    /// Drops the least recently drawn pictures until roughly `estimated`
    /// more bytes fit the budget (#594), and returns them so their decoded
    /// pixels can leave GPUI's asset cache ([`release`]). Pictures still
    /// loading and ones that failed stay: the loading one redraws its
    /// viewers when it arrives, and a failure is not retried during the
    /// session.
    #[must_use]
    fn evict(&mut self, estimated: usize) -> Vec<Arc<Image>> {
        let mut evicted = Vec::new();
        while self.bytes.saturating_add(estimated) > MAX_CACHE_BYTES {
            let Some(victim) = self
                .entries
                .iter()
                .filter(|(_, slot)| matches!(slot.entry, Entry::Ready(_)))
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(key, _)| key.clone())
            else {
                // Nothing to drop: the budget stays over for now.
                break;
            };
            if let Some(slot) = self.entries.remove(&victim) {
                self.bytes = self.bytes.saturating_sub(slot.bytes);
                if let Entry::Ready(image) = slot.entry {
                    evicted.push(image);
                }
            }
        }
        evicted
    }
}

/// Lets GPUI drop the decoded pixels of evicted pictures: GPUI keeps them
/// until told otherwise, and dropping only our `Arc<Image>` would leave them
/// there for the rest of the session. Every cached picture claims its asset
/// when it arrives; the asset goes once the last entry with the same bytes
/// (the same [`Image::id`]) releases it, so a picture still cached under
/// another key keeps its pixels.
fn release(evicted: Vec<Arc<Image>>, cx: &mut App) {
    for image in evicted {
        image.release_asset(cx);
    }
}

/// The thumbnail of `mxc_uri` at `size` logical pixels, or `None` while it
/// loads or if it failed. Asks for twice the size so HiDPI screens stay
/// sharp, rounded by [`fetch_pixels`], and shares it with the other sizes
/// rounding to the same fetch.
///
/// `view` is the view drawing it (`window.current_view()`, or
/// `cx.entity_id()` in a view's own render), redrawn once it arrives; `None`
/// redraws every window.
pub fn thumbnail(
    mxc_uri: &str,
    size: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<Image>> {
    load(mxc_uri, Variant::Square(fetch_pixels(size)), view, cx)
}

/// [`thumbnail`], moving if the picture is a GIF or animated WebP. Until
/// it loads, reuse a still thumbnail if available. Only request a new
/// still on failure so startup does not fetch every avatar twice.
pub fn animated_thumbnail(
    mxc_uri: &str,
    size: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<Image>> {
    let pixels = fetch_pixels(size);
    let animated = Variant::AnimatedSquare(pixels);
    load(mxc_uri, animated, view, cx).or_else(|| {
        if cx.default_global::<ImageCache>().use_still(mxc_uri, pixels) {
            load(mxc_uri, Variant::Square(pixels), view, cx)
        } else {
            None
        }
    })
}

/// The profile banner at `mxc_uri`, or `None` while it loads or if it
/// failed. `view` as for [`thumbnail`].
pub fn banner(mxc_uri: &str, view: Option<EntityId>, cx: &mut App) -> Option<Arc<Image>> {
    load(mxc_uri, Variant::Banner, view, cx)
}

fn load(
    mxc_uri: &str,
    variant: Variant,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<Image>> {
    let key = (mxc_uri.to_owned(), variant);
    {
        let cache = cx.default_global::<ImageCache>();
        cache.clock += 1;
        if let Some(slot) = cache.entries.get_mut(&key) {
            // Drawn again: it is among the most recently used now.
            slot.last_used = cache.clock;
            return match &slot.entry {
                Entry::Ready(image) => Some(image.clone()),
                Entry::Failed => None,
                Entry::Loading => {
                    cache.waiting.wait(key, view);
                    None
                }
            };
        }
    }
    // A new picture. Room is made when it arrives and its bytes count.
    let cache = cx.default_global::<ImageCache>();
    cache.entries.insert(
        key.clone(),
        Slot {
            entry: Entry::Loading,
            bytes: 0,
            last_used: cache.clock,
        },
    );
    cache.waiting.wait(key.clone(), view);

    let state = AppState::global(cx);
    let core = state.read(cx).core();
    let request = match variant {
        Variant::Square(pixels) => core.fetch_thumbnail(key.0.clone(), pixels, pixels),
        Variant::AnimatedSquare(pixels) => {
            core.fetch_animated_thumbnail(key.0.clone(), pixels, pixels)
        }
        Variant::Banner => core.fetch_scaled_thumbnail(key.0.clone(), BANNER_SIZE.0, BANNER_SIZE.1),
    };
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
                tracing::debug!("loading {} failed: {err:#}", key.0);
                Entry::Failed
            }
        };
        cx.update(|cx| {
            let cache = cx.default_global::<ImageCache>();
            let redraw = cache.waiting.arrived(&key);
            let bytes = if matches!(entry, Entry::Ready(_)) {
                estimated_bytes(&key.1)
            } else {
                0
            };
            // The arriving picture counts towards the budget now.
            let evicted = cache.evict(bytes);
            cache.bytes = cache.bytes.saturating_add(bytes);
            let claimed = match &entry {
                Entry::Ready(image) => Some(image.clone()),
                Entry::Loading | Entry::Failed => None,
            };
            cache.entries.insert(
                key,
                Slot {
                    entry,
                    bytes,
                    last_used: cache.clock,
                },
            );
            // Claimed before the release, so evicting a picture with the
            // same bytes keeps the pixels this one is about to draw.
            if let Some(image) = claimed {
                image.claim_asset(cx);
            }
            release(evicted, cx);
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

/// [`sniff_format`] for bytes that go to GPUI as an [`Image`]: GPUI decodes
/// them without limits, every frame of an animation included, so a picture
/// that would take more than [`diddy_core::image_limits::MAX_DECODED_BYTES`]
/// or that its decoder would never finish is refused here like a file that is
/// no picture. Decodes a GIF once: call it off the UI thread.
pub(crate) fn decodable_format(bytes: &[u8]) -> Option<ImageFormat> {
    let format = sniff_format(bytes)?;
    diddy_core::image_limits::gpui_may_decode(bytes).then_some(format)
}

/// `bytes` as a picture for GPUI, if it can decode them or they are a HEIC,
/// which it gets as a PNG. Reads every chunk of an animation, copies and
/// hashes the bytes: call it off the UI thread.
pub(crate) fn encoded_image(bytes: Arc<Vec<u8>>) -> Option<Image> {
    if diddy_core::heif::is_heic(&bytes) {
        let png = png_of(&diddy_core::heif::decode(&bytes)?)?;
        return Some(Image::from_bytes(ImageFormat::Png, png));
    }
    let format = decodable_format(&bytes)?;
    Some(Image::from_bytes(format, Arc::unwrap_or_clone(bytes)))
}

/// Quickly rather than small: the PNG only stays in memory.
fn png_of(picture: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut png = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive);
    picture.write_with_encoder(encoder).ok()?;
    Some(png)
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
    fn a_heic_reaches_gpui_as_a_png() {
        let heic = include_bytes!("../../diddy-core/src/fixtures/heif/rotated.heic");
        let image = encoded_image(Arc::new(heic.to_vec())).expect("heic");
        assert_eq!(image.format, ImageFormat::Png);
        let picture = image::load_from_memory(&image.bytes).expect("png");
        assert_eq!((picture.width(), picture.height()), (112, 160));
        assert!(encoded_image(Arc::new(heic[..300].to_vec())).is_none());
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

    #[test]
    fn the_budget_estimates_decoded_sizes() {
        assert_eq!(estimated_bytes(&Variant::Square(64)), 64 * 64 * 4);
        assert_eq!(estimated_bytes(&Variant::AnimatedSquare(32)), 32 * 32 * 4);
        assert_eq!(estimated_bytes(&Variant::Banner), 800 * 600 * 4);
    }

    #[test]
    fn animated_thumbnails_only_start_a_second_request_after_failure() {
        let mut cache = ImageCache::default();
        let uri = "mxc://x/photo";
        let slot = |entry| Slot {
            entry,
            bytes: 0,
            last_used: 0,
        };
        let animated = (uri.to_owned(), Variant::AnimatedSquare(64));
        cache.entries.insert(animated.clone(), slot(Entry::Loading));
        assert!(!cache.use_still(uri, 64));
        let still = (uri.to_owned(), Variant::Square(64));
        cache.entries.insert(still.clone(), slot(Entry::Loading));
        assert!(cache.use_still(uri, 64));
        cache.entries.remove(&still);
        cache.entries.insert(animated, slot(Entry::Failed));
        assert!(cache.use_still(uri, 64));
        assert!(!cache.use_still(uri, 96));
    }

    fn put_banner(cache: &mut ImageCache, uri: &str, last_used: u64) {
        let variant = Variant::Banner;
        let bytes = estimated_bytes(&variant);
        cache.bytes += bytes;
        cache.entries.insert(
            (uri.to_owned(), variant),
            Slot {
                entry: Entry::Ready(Arc::new(Image::from_bytes(ImageFormat::Png, Vec::new()))),
                bytes,
                last_used,
            },
        );
    }

    #[test]
    fn eviction_drops_the_least_recently_drawn_pictures() {
        let mut cache = ImageCache::default();
        let capacity = MAX_CACHE_BYTES / estimated_bytes(&Variant::Banner);
        for index in 1..=capacity {
            put_banner(&mut cache, &format!("b{index}"), index as u64);
        }
        // Making room for one more drops the one drawn longest ago, and
        // hands it back so GPUI can drop its pixels too.
        let evicted = cache.evict(estimated_bytes(&Variant::Banner));
        assert_eq!(evicted.len(), 1);
        assert_eq!(cache.entries.len(), capacity - 1);
        assert!(
            !cache
                .entries
                .contains_key(&("b1".to_owned(), Variant::Banner))
        );
        assert!(
            cache
                .entries
                .contains_key(&("b2".to_owned(), Variant::Banner))
        );
    }

    #[test]
    fn eviction_keeps_loading_and_failed_pictures() {
        let mut cache = ImageCache::default();
        let capacity = MAX_CACHE_BYTES / estimated_bytes(&Variant::Banner);
        for index in 1..=capacity {
            put_banner(&mut cache, &format!("b{index}"), index as u64);
        }
        cache.entries.insert(
            ("stalled".to_owned(), Variant::Banner),
            Slot {
                entry: Entry::Loading,
                bytes: 0,
                last_used: 0,
            },
        );
        cache.entries.insert(
            ("broken".to_owned(), Variant::Banner),
            Slot {
                entry: Entry::Failed,
                bytes: 0,
                last_used: 0,
            },
        );
        // Far past the budget: the old banners go, the two above stay.
        cache.clock = 100;
        let evicted = cache.evict(estimated_bytes(&Variant::Banner) * 4);
        assert_eq!(evicted.len(), 4);
        assert!(
            cache
                .entries
                .contains_key(&("stalled".to_owned(), Variant::Banner))
        );
        assert!(
            cache
                .entries
                .contains_key(&("broken".to_owned(), Variant::Banner))
        );
        assert!(
            !cache
                .entries
                .contains_key(&("b1".to_owned(), Variant::Banner))
        );
        // What is left fits the budget again.
        assert!(cache.bytes <= MAX_CACHE_BYTES);
    }
}
