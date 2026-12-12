//! Images from the homeserver (avatars, thumbnails) for GPUI elements.
//!
//! The core caches the bytes; this keeps the decoded `gpui::Image` per URI and
//! size so a render pass never asks the core twice, and redraws the views
//! that waited for an image once it arrives ([`crate::waiting`]).

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, EntityId, Global, Image, ImageFormat};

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
    /// Cropped to a square of this many logical pixels.
    Square(u32),
    /// The same, moving if the picture does.
    AnimatedSquare(u32),
    /// Scaled down with its own aspect ratio, for profile banners.
    Banner,
}

#[derive(Default)]
struct ImageCache {
    entries: HashMap<(String, Variant), Entry>,
    waiting: Waiting<(String, Variant)>,
}

impl Global for ImageCache {}

/// The thumbnail of `mxc_uri` at `size` logical pixels, or `None` while it
/// loads or if it failed. Asks for twice the size so HiDPI screens stay sharp.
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
    load(mxc_uri, Variant::Square(size), view, cx)
}

/// [`thumbnail`], moving if the picture is a GIF or animated WebP. Until
/// the moving one has loaded, or if it fails, the still one is shown.
pub fn animated_thumbnail(
    mxc_uri: &str,
    size: u32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<Arc<Image>> {
    load(mxc_uri, Variant::AnimatedSquare(size), view, cx)
        .or_else(|| thumbnail(mxc_uri, size, view, cx))
}

/// The profile banner at `mxc_uri`, or `None` while it loads or if it failed.
/// `view` as for [`thumbnail`].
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
    let cache = cx.default_global::<ImageCache>();
    match cache.entries.get(&key) {
        Some(Entry::Ready(image)) => return Some(image.clone()),
        Some(Entry::Failed) => return None,
        Some(Entry::Loading) => {
            cache.waiting.wait(key, view);
            return None;
        }
        None => {}
    }
    cache.entries.insert(key.clone(), Entry::Loading);
    cache.waiting.wait(key.clone(), view);

    let state = AppState::global(cx);
    let core = state.read(cx).core();
    let request = match variant {
        Variant::Square(size) => {
            let pixels = size.saturating_mul(2);
            core.fetch_thumbnail(key.0.clone(), pixels, pixels)
        }
        Variant::AnimatedSquare(size) => {
            let pixels = size.saturating_mul(2);
            core.fetch_animated_thumbnail(key.0.clone(), pixels, pixels)
        }
        Variant::Banner => core.fetch_scaled_thumbnail(key.0.clone(), 800, 600),
    };
    cx.spawn(async move |cx| {
        let entry = match request.await {
            Ok(bytes) => match sniff_format(&bytes) {
                Some(format) => Entry::Ready(Arc::new(Image::from_bytes(format, bytes.to_vec()))),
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
            cache.entries.insert(key, entry);
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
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
}
