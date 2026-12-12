//! Moving timeline pictures (GIF, animated WebP and PNG), played at their own
//! pace instead of GPUI's: see [`crate::animation_model`].
//!
//! The frames are decoded once on a background thread, each into its own
//! `RenderImage`, and the view that shows one is asked to render again only
//! when the frame shown is over. Like GPUI, a picture stands still while no
//! window of the app is active or the system asks for reduced motion.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use diddy_core::{FetchFormat, MediaSourceRef};
use gpui::{App, AppContext as _, Context, EntityId, Global, ImageFormat, RenderImage};
use image::{AnimationDecoder as _, Frame};

use crate::animation_model::{frame_at, played_delay};
use crate::images::sniff_format;
use crate::state::AppState;
use crate::waiting::{self, Waiting};

/// Moving pictures kept decoded at once; older ones are decoded again when
/// they come back into view.
const MAX_ANIMATIONS: usize = 24;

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
    /// Ready entries, least recently shown first.
    order: VecDeque<(MediaSourceRef, FetchFormat)>,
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
    let animations = cx.default_global::<Animations>();
    match animations.entries.get(&key) {
        Some(Entry::Ready(animation)) => {
            let animation = animation.clone();
            if let Some(ix) = animations.order.iter().position(|k| *k == key) {
                let shown = animations.order.remove(ix).expect("index exists");
                animations.order.push_back(shown);
            }
            return Moving::Ready(animation);
        }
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
        let decoded = match request.await {
            Ok(bytes) => cx.background_spawn(async move { decode(&bytes) }).await,
            Err(err) => {
                tracing::debug!("loading {} failed: {err:#}", key.0.uri());
                None
            }
        };
        cx.update(|cx| {
            let entry = match decoded {
                Some((frames, delays_ms)) => Entry::Ready(Arc::new(Animation {
                    frames: frames
                        .into_iter()
                        .map(|frame| Arc::new(RenderImage::new(vec![frame])))
                        .collect(),
                    delays_ms,
                    started: Instant::now(),
                })),
                None => Entry::Still,
            };
            let animations = cx.default_global::<Animations>();
            let ready = matches!(entry, Entry::Ready(_));
            let redraw = animations.waiting.arrived(&key);
            animations.entries.insert(key.clone(), entry);
            let mut evicted = Vec::new();
            if ready {
                animations.order.push_back(key);
                while animations.order.len() > MAX_ANIMATIONS {
                    let Some(old) = animations.order.pop_front() else {
                        break;
                    };
                    if let Some(Entry::Ready(old)) = animations.entries.remove(&old) {
                        evicted.push(old);
                    }
                }
            }
            // GPUI keeps uploaded pictures until told otherwise. A view
            // reused from the last frame may still paint a dropped one, so
            // then every view is drawn again.
            let dropped = !evicted.is_empty();
            for animation in evicted {
                for frame in &animation.frames {
                    cx.drop_image(frame.clone(), None);
                }
            }
            if dropped {
                cx.refresh_windows();
            } else {
                waiting::redraw(redraw, cx);
            }
        });
    })
    .detach();
    Moving::Loading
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
    let deadline = Instant::now() + wait;
    let view = cx.entity_id();
    let wakes = &mut cx.default_global::<Animations>().wakes;
    if wakes.get(&view).is_some_and(|pending| *pending <= deadline) {
        return;
    }
    wakes.insert(view, deadline);
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(wait).await;
        this.update(cx, |_, cx| {
            let wakes = &mut cx.default_global::<Animations>().wakes;
            // A sooner wake replaced this one and renders instead.
            if wakes.get(&view) != Some(&deadline) {
                return;
            }
            wakes.remove(&view);
            // Like GPUI: no motion while the app is in the background. Its
            // windows render again when one becomes active.
            if cx.active_window().is_some() {
                cx.notify();
            }
        })
        .ok();
    })
    .detach();
}

/// The BGRA frames and played delays of a moving picture, or `None` if it
/// has a single frame, is not a GIF, WebP or PNG, or its frames would take
/// more than `crate::apng::MAX_FRAME_BYTES`.
fn decode(bytes: &[u8]) -> Option<(Vec<Frame>, Vec<u32>)> {
    let frames = match sniff_format(bytes)? {
        ImageFormat::Gif => collect(
            image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
                .ok()?
                .into_frames(),
        )?,
        ImageFormat::Webp => {
            let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            collect(decoder.into_frames())?
        }
        // Already in BGRA.
        ImageFormat::Png => crate::apng::frames(bytes, crate::apng::MAX_FRAME_BYTES)?,
        _ => return None,
    };
    if frames.len() < 2 {
        return None;
    }
    let delays = frames
        .iter()
        .map(|frame| {
            let (numer, denom) = frame.delay().numer_denom_ms();
            played_delay(numer.checked_div(denom).unwrap_or(0))
        })
        .collect();
    Some((frames, delays))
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
    fn a_gif_is_split_into_frames_with_played_delays() {
        let (frames, delays) = decode(&gif(&[50, 0, 200])).expect("animated");
        assert_eq!(frames.len(), 3);
        assert_eq!(delays, [50, 100, 200]);
        // BGRA: the red of frame 1 moved to the third byte.
        let [blue, _, red, _] = frames[1].buffer().get_pixel(0, 0).0;
        assert!(red > 50 && blue < 20, "{red} {blue}");
    }

    #[test]
    fn a_single_frame_or_unknown_bytes_stand_still() {
        assert!(decode(&gif(&[50])).is_none());
        assert!(decode(b"not a picture").is_none());
    }
}
