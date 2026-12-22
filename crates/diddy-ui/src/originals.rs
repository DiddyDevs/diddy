//! The full-size originals of pictures, decoded, for the viewer.
//!
//! A preview is far smaller than the viewer shows it, so opening a picture
//! looked pixelated until the original had been downloaded and decoded.
//! Both start while the pointer rests on the picture ([`hovered`]). One
//! original is held at a time, and only for a while: a photo takes some 50 MB.

use std::sync::Arc;
use std::time::Duration;

use diddy_core::{FetchFormat, MediaContent, MediaSourceRef};
use futures_util::FutureExt as _;
use futures_util::future::Shared;
use gpui::{App, AppContext as _, Global, RenderImage, Task};

use crate::media_model::worth_preparing;
use crate::settings as prefs;
use crate::state::AppState;

/// An original on its way: `None` if it could not be loaded.
pub type Loading = Shared<Task<Option<Arc<RenderImage>>>>;

/// How long the pointer rests on a picture before its original is loaded, so
/// that crossing pictures or scrolling past them loads nothing.
const DWELL: Duration = Duration::from_millis(80);
/// How long an original is kept after the pointer left its picture.
const KEEP: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Originals {
    held: Option<(MediaSourceRef, Loading)>,
    /// Waits for [`DWELL`] or [`KEEP`]; a newer one replaces it.
    timer: Option<Task<()>>,
}

impl Global for Originals {}

/// The pointer came onto the picture of `media` in the timeline or left it.
pub fn hovered(media: &MediaContent, over: bool, cx: &mut App) {
    if !worth_preparing(media, prefs::get(cx).media_auto_load) {
        return;
    }
    let source = media.source.clone();
    let timer = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(if over { DWELL } else { KEEP })
            .await;
        cx.update(|cx| {
            if over {
                let original = load(&source, cx);
                cx.default_global::<Originals>().held = Some((source, original));
            } else {
                cx.default_global::<Originals>().held = None;
            }
        });
    });
    cx.default_global::<Originals>().timer = Some(timer);
}

/// What `original` came to, if it is there already.
pub fn finished(original: &Loading) -> Option<Option<Arc<RenderImage>>> {
    // `Shared::peek` only knows what somebody has waited for.
    original.clone().now_or_never()
}

/// The original of `source`: the one held, else it starts to load.
pub fn load(source: &MediaSourceRef, cx: &mut App) -> Loading {
    if let Some((held, original)) = &cx.default_global::<Originals>().held
        && held == source
        // One that failed is tried again.
        && !matches!(finished(original), Some(None))
    {
        return original.clone();
    }
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), FetchFormat::File);
    let renderer = cx.svg_renderer();
    cx.background_spawn(async move {
        let bytes = match request.await {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::debug!("loading an original failed: {error:#}");
                return None;
            }
        };
        // GPUI cannot decode HEIC: its pixels are painted as they are decoded.
        if diddy_core::heif::is_heic(&bytes) {
            let frame = crate::preview_shrink::bgra(diddy_core::heif::decode(&bytes)?);
            return Some(Arc::new(RenderImage::new(vec![frame])));
        }
        let image = crate::images::encoded_image(bytes)?;
        match image.to_image_data(renderer) {
            Ok(picture) => Some(picture),
            Err(error) => {
                tracing::debug!("decoding an original failed: {error:#}");
                None
            }
        }
    })
    .shared()
}
