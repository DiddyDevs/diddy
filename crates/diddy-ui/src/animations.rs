//! Moving timeline pictures (GIF, animated WebP and PNG), played at their own
//! pace instead of GPUI's: see [`crate::animation_model`].
//!
//! The frames are decoded once on a background thread, each into its own
//! `RenderImage`, and the view that shows one is asked to render again only
//! when the frame shown is over. Like GPUI, a picture stands still while no
//! window of the app is active or the system asks for reduced motion.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use diddy_core::{FetchFormat, MediaSourceRef};
use gpui::{App, Context, EntityId, Global, ImageFormat, RenderImage};
use image::{AnimationDecoder as _, Frame, ImageDecoder as _};

use crate::animation_model::{frame_at, played_delay};
use crate::images::sniff_format;
use crate::media_budget::{self, Key, Source};
use crate::state::AppState;
use crate::waiting::{self, Waiting};

/// The frames of one moving picture.
pub struct Animation {
    frames: Vec<Arc<RenderImage>>,
    /// Played delays in milliseconds, one per frame.
    delays_ms: Vec<u32>,
    started: Instant,
}

impl Animation {
    pub fn first_frame(&self) -> Arc<RenderImage> {
        self.frames[0].clone()
    }
}

/// What [`moving`] has for a picture.
pub enum Moving {
    Loading,
    Ready(Arc<Animation>),
    /// A single frame, or not a format played here: show it as a still
    /// picture through [`crate::media_cache::preview`].
    Still,
}

enum Entry {
    Loading,
    Ready(Arc<Animation>),
    Still,
}

#[derive(Default)]
struct Animations {
    entries: HashMap<(MediaSourceRef, FetchFormat), Entry>,
    /// The next render each view asked for, so it is asked for once.
    wakes: HashMap<EntityId, Instant>,
    /// The views to redraw once a picture is decoded.
    waiting: Waiting<(MediaSourceRef, FetchFormat)>,
}

impl Global for Animations {}

/// The frames of the moving picture `source`, loading them on first use.
/// `view` is redrawn once they are there (`None`: every window).
pub fn moving(
    source: &MediaSourceRef,
    format: FetchFormat,
    view: Option<EntityId>,
    cx: &mut App,
) -> Moving {
    let key = (source.clone(), format);
    media_budget::draw(Key::Animation(key.clone()), view, cx);
    let animations = cx.default_global::<Animations>();
    match animations.entries.get(&key) {
        Some(Entry::Ready(animation)) => return Moving::Ready(animation.clone()),
        Some(Entry::Loading) => {
            animations.waiting.wait(key, view);
            return Moving::Loading;
        }
        Some(Entry::Still) => return Moving::Still,
        None => {}
    }
    animations.entries.insert(key.clone(), Entry::Loading);
    animations.waiting.wait(key.clone(), view);

    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), format);
    cx.spawn(async move |cx| {
        let result = request.await;
        let decoder = crate::media_decoder::Decoder::acquire().await;
        if cx.update(|cx| {
            if !media_budget::scrolled_past(&Key::Animation(key.clone()), view, cx) {
                return false;
            }
            let cache = cx.default_global::<Animations>();
            cache.entries.remove(&key);
            cache.waiting.arrived(&key);
            true
        }) {
            return;
        }
        let decoded = match (result, decoder) {
            (Ok(bytes), Some(worker)) => worker.run(move || decode(&bytes)).await,
            (Ok(_), None) => None,
            (Err(err), _) => {
                tracing::debug!("loading {} failed: {err:#}", key.0.uri());
                None
            }
        };
        cx.update(|cx| {
            let animations = cx.default_global::<Animations>();
            let redraw = animations.waiting.arrived(&key);
            if let Some((frames, delays_ms)) = decoded {
                let bytes = frames
                    .iter()
                    .map(|frame| frame.buffer().as_raw().len())
                    .sum();
                let animation = Arc::new(Animation {
                    frames: frames
                        .into_iter()
                        .map(|frame| Arc::new(RenderImage::new(vec![frame])))
                        .collect(),
                    delays_ms,
                    started: Instant::now(),
                });
                animations
                    .entries
                    .insert(key.clone(), Entry::Ready(animation));
                media_budget::ready(Key::Animation(key), bytes, cx);
            } else {
                animations.entries.insert(key, Entry::Still);
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    Moving::Loading
}

pub(crate) fn evict(source: Source, cx: &mut App) {
    if let Some(Entry::Ready(animation)) = cx.default_global::<Animations>().entries.remove(&source)
    {
        for frame in &animation.frames {
            cx.drop_image(frame.clone(), None);
        }
    }
}

/// The frame of `animation` to show now. Asks for `cx`'s view to render
/// again when that frame is over, unless the picture should stand still.
pub fn current_frame<V: 'static>(animation: &Animation, cx: &mut Context<V>) -> Arc<RenderImage> {
    if animation.frames.len() < 2 || cx.reduce_motion() {
        return animation.first_frame();
    }
    let elapsed = u64::try_from(animation.started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (ix, remaining_ms) = frame_at(&animation.delays_ms, elapsed);
    if remaining_ms != u64::MAX {
        wake_in(Duration::from_millis(remaining_ms), cx);
    }
    animation.frames[ix].clone()
}

/// Renders `cx`'s view again after `wait`, once for all its moving pictures.
fn wake_in<V: 'static>(wait: Duration, cx: &mut Context<V>) {
    wake_view(cx.entity_id(), wait, cx);
}

/// Renders `view` again after `wait`, once for all its moving pictures: a
/// sooner request replaces a later one that is still pending.
pub(crate) fn wake_view(view: EntityId, wait: Duration, cx: &mut App) {
    let deadline = Instant::now() + wait;
    let wakes = &mut cx.default_global::<Animations>().wakes;
    if wakes.get(&view).is_some_and(|pending| *pending <= deadline) {
        return;
    }
    wakes.insert(view, deadline);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            let wakes = &mut cx.default_global::<Animations>().wakes;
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

/// The BGRA frames and played delays of a moving picture, or `None` if it
/// has a single frame, is not a GIF, WebP or PNG, or its frames would take
/// more than `crate::apng::MAX_FRAME_BYTES`.
fn decode(bytes: &[u8]) -> Option<(Vec<Frame>, Vec<u32>)> {
    let mut frames = decode_frames(bytes)?;
    let delays = frames
        .iter()
        .map(|frame| {
            let (numer, denom) = frame.delay().numer_denom_ms();
            played_delay(numer.checked_div(denom).unwrap_or(0))
        })
        .collect();
    // Several animations can be on screen at once. Preserve all frames
    // and their timing, scaling only the inline copy of large animations.
    fit_frames(&mut frames, 12 * 1024 * 1024);
    Some((frames, delays))
}

/// The BGRA frames of a GIF, animated WebP or animated PNG, with their own
/// delays. `None` for a still picture, another format, or frames that would
/// take more than `crate::apng::MAX_FRAME_BYTES`.
pub(crate) fn decode_frames(bytes: &[u8]) -> Option<Vec<Frame>> {
    let format = sniff_format(bytes)?;
    // Measured from the headers before decoding, so a picture that claims
    // huge frames or thousands of them is shown still instead.
    if !crate::apng::fits(bytes, crate::apng::MAX_FRAME_BYTES) {
        return None;
    }
    let frames = match format {
        ImageFormat::Gif => {
            let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
            decoder
                .set_limits(diddy_core::image_limits::limits())
                .ok()?;
            collect(decoder.into_frames())?
        }
        ImageFormat::Webp => {
            let mut decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            decoder
                .set_limits(diddy_core::image_limits::limits())
                .ok()?;
            collect(decoder.into_frames())?
        }
        // Already in BGRA.
        ImageFormat::Png => crate::apng::frames(bytes, crate::apng::MAX_FRAME_BYTES)?,
        _ => return None,
    };
    (frames.len() >= 2).then_some(frames)
}

pub(crate) fn fit_frames(frames: &mut [Frame], limit: usize) {
    let bytes: usize = frames
        .iter()
        .map(|frame| frame.buffer().as_raw().len())
        .sum();
    if bytes <= limit {
        return;
    }
    let scale = (limit as f64 / bytes as f64).sqrt();
    for frame in frames {
        let (w, h) = frame.buffer().dimensions();
        let scaled = |n| ((f64::from(n) * scale) as u32).max(1);
        *frame.buffer_mut() = image::imageops::thumbnail(frame.buffer(), scaled(w), scaled(h));
    }
}

/// All frames in GPUI's BGRA order, or `None` if one fails or they would
/// take more than `crate::apng::MAX_FRAME_BYTES`.
fn collect(frames: image::Frames<'_>) -> Option<Vec<Frame>> {
    let mut out = Vec::new();
    let mut total = 0usize;
    for frame in frames {
        let mut frame = frame.ok()?;
        total = total.saturating_add(frame.buffer().as_raw().len());
        if total > crate::apng::MAX_FRAME_BYTES {
            return None;
        }
        for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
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
        let (mut frames, _) = decode(&gif(&[50, 100, 200])).expect("gif");
        let delays: Vec<_> = frames.iter().map(Frame::delay).collect();
        fit_frames(&mut frames, 3 * 2 * 2 * 4);
        assert!(frames.iter().all(|f| f.buffer().dimensions() == (2, 2)));
        assert_eq!(frames.iter().map(Frame::delay).collect::<Vec<_>>(), delays);
    }

    #[test]
    fn a_gif_is_split_into_frames_with_played_delays() {
        let (frames, delays) = decode(&gif(&[50, 0, 200])).expect("animated");
        assert_eq!(frames.len(), 3);
        assert_eq!(delays, [50, 100, 200]);
        // BGRA: the red of frame 1 moved to the third byte.
        let [blue, _, red, _] = frames[1].buffer().get_pixel(0, 0).0;
        assert!(red > 50 && blue < 20, "{red} {blue}");
    }

    #[test]
    fn the_frame_budget_is_checked_from_the_headers() {
        let bytes = gif(&[50, 100, 200]);
        // Three frames of 4 × 4 RGBA pixels.
        assert!(crate::apng::fits(&bytes, 3 * 4 * 4 * 4));
        assert!(!crate::apng::fits(&bytes, 3 * 4 * 4 * 4 - 1));
    }

    #[test]
    fn a_single_frame_or_unknown_bytes_stand_still() {
        assert!(decode(&gif(&[50])).is_none());
        assert!(decode(b"not a picture").is_none());
    }
}
