//! The originals of pictures, decoded for the viewer.
//!
//! A preview is far smaller than the viewer shows it, so opening a picture
//! looked pixelated until the original had been downloaded and decoded.
//! Both start while the pointer rests on the picture ([`hovered`]). It is
//! decoded for the window it is shown in: at its own size a photo takes some
//! 50 MB, and as much again on the GPU. Only zooming in needs that. One
//! original is held at a time, and only for a while.

use std::sync::Arc;
use std::time::Duration;

use diddy_core::{FetchFormat, MediaContent, MediaSourceRef};
use futures_util::FutureExt as _;
use futures_util::future::Shared;
use gpui::{App, Global, RenderImage, Task, Window};

use crate::media_budget;
use crate::media_model::worth_preparing;
use crate::settings as prefs;
use crate::state::AppState;

/// An original, decoded.
#[derive(Clone)]
pub struct Original {
    pub image: Arc<RenderImage>,
    /// The picture's own size in pixels; `image` may be smaller.
    pub natural: (u32, u32),
}

impl Original {
    /// Whether `image` has too few pixels to be drawn `width` pixels wide,
    /// and the file has more.
    pub fn too_small_for(&self, width: f32) -> bool {
        let drawn_from = self.image.size(0).width.0;
        coarse(drawn_from.unsigned_abs(), self.natural.0, width)
    }
}

/// A few pixels less than drawn are nothing anybody sees.
fn coarse(decoded: u32, natural: u32, drawn: f32) -> bool {
    decoded < natural && drawn > decoded as f32 * 1.02
}

/// An original on its way: `None` if it could not be loaded.
pub type Loading = Shared<Task<Option<Original>>>;

/// How long the pointer rests on a picture before its original is loaded, so
/// that crossing pictures or scrolling past them loads nothing.
const DWELL: Duration = Duration::from_millis(80);
/// How long an original is kept after the pointer left its picture.
const KEEP: Duration = Duration::from_secs(10);
/// Upper bound on how long a hover-prepared original stays held even if
/// `on_hover(false)` never fires (e.g. clicking to open the viewer, scrolling
/// away or switching rooms).
const MAX_HELD: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Originals {
    held: Option<((MediaSourceRef, u32), Loading)>,
    /// Waits for [`DWELL`] or [`KEEP`]; a newer one replaces it.
    timer: Option<Task<()>>,
}

impl Global for Originals {}

/// Drops any hover-prepared original (e.g. when the window is hidden or closed
/// to the tray).
pub(crate) fn clear(cx: &mut App) {
    if cx.has_global::<Originals>() {
        let originals = cx.global_mut::<Originals>();
        originals.held = None;
        originals.timer = None;
    }
}

/// The pointer came onto the picture of `media` in the timeline or left it.
/// `side` as for [`load`].
pub fn hovered(media: &MediaContent, over: bool, side: u32, cx: &mut App) {
    // A moving picture is played, not decoded as a whole.
    if media.animated || !worth_preparing(media, prefs::get(cx).media_auto_load) {
        return;
    }
    let source = media.source.clone();
    let timer = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(if over { DWELL } else { KEEP })
            .await;
        if over {
            cx.update(|cx| {
                let original = load(&source, side, cx);
                cx.default_global::<Originals>().held = Some(((source, side), original));
            });
            // Safety expiry if `on_hover(false)` never fires.
            cx.background_executor().timer(MAX_HELD).await;
            cx.update(|cx| {
                cx.default_global::<Originals>().held = None;
            });
        } else {
            cx.update(|cx| {
                cx.default_global::<Originals>().held = None;
            });
        }
    });
    cx.default_global::<Originals>().timer = Some(timer);
}

/// What `original` came to, if it is there already.
pub fn finished(original: &Loading) -> Option<Option<Original>> {
    // `Shared::peek` only knows what somebody has waited for.
    original.clone().now_or_never()
}

pub(crate) fn usage(cx: &mut App) -> media_budget::Usage {
    let held = cx.default_global::<Originals>().held.as_ref();
    let held = held.and_then(|(_, original)| finished(original)?);
    media_budget::Usage {
        kind: "prepared originals",
        entries: usize::from(held.is_some()),
        bytes: held.map_or(0, |held| media_budget::pixel_bytes(&held.image)),
    }
}

/// The longest side a picture can have in `window`, in physical pixels.
pub fn side_in(window: &Window) -> u32 {
    let size = window.viewport_size();
    (f32::from(size.width.max(size.height)) * window.scale_factor()).ceil() as u32
}

/// The original of `source`, at most `side` pixels long: the one held, else it
/// starts to load. Taking ownership hands the prepared future to the caller so
/// `Originals` does not pin it after the viewer closes.
pub fn load(source: &MediaSourceRef, side: u32, cx: &mut App) -> Loading {
    if let Some((_, original)) =
        cx.default_global::<Originals>()
            .held
            .take_if(|(held, original)| {
                *held == (source.clone(), side) && !matches!(finished(original), Some(None))
            })
    {
        return original;
    }
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), FetchFormat::File);
    crate::spawn_request(cx, async move {
        let bytes = match request.await {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::debug!("loading an original failed: {error:#}");
                return None;
            }
        };
        decode(&bytes, side)
    })
    .shared()
}

fn decode(bytes: &[u8], side: u32) -> Option<Original> {
    let (_, mut picture) = diddy_core::image_limits::decode(bytes)?;
    let natural = (picture.width(), picture.height());
    if natural.0.max(natural.1) > side {
        picture = picture.thumbnail(side, side);
    }
    let frame = crate::preview_shrink::bgra(picture.into_rgba8());
    Some(Original {
        image: Arc::new(RenderImage::new(vec![frame])),
        natural,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_original_is_decoded_for_the_window_and_knows_its_own_size() {
        let mut png = Vec::new();
        image::RgbImage::new(400, 200)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode");
        let size = |side| {
            let original = decode(&png, side).expect("a picture");
            let size = original.image.size(0);
            (original.natural, (size.width.0, size.height.0))
        };
        assert_eq!(size(100), ((400, 200), (100, 50)));
        assert_eq!(size(u32::MAX), ((400, 200), (400, 200)));
        assert!(decode(b"no picture", 100).is_none());
    }

    #[test]
    fn only_zooming_past_the_decoded_pixels_asks_for_more() {
        assert!(!coarse(1280, 4000, 900.));
        assert!(!coarse(1280, 4000, 1281.));
        assert!(coarse(1280, 4000, 2560.));
        // All there is.
        assert!(!coarse(800, 800, 2560.));
    }
}
