//! The browser decodes the decrypted attachment and supplies frames to the
//! existing GPUI player. Never point a media element at an authenticated URL.
use super::*;
use crate::canvas_image::image_on;
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;
use web_sys::js_sys::{Array, Uint8Array};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_name=diddyOpenVideo)]
    fn open_video(data: &[u8], start: f64, muted: bool) -> Result<(), JsValue>;
    #[wasm_bindgen(catch,js_name=diddyVideo)]
    fn video(action: &str, value: f64) -> Result<(), JsValue>;
    #[wasm_bindgen(catch,js_name=diddyVideoFrame)]
    fn sample(w: u32, h: u32) -> Result<Array, JsValue>;
}
pub(super) struct Player {
    pub source: MediaSourceRef,
    pub size: (u32, u32),
    pub painted: bool,
    pub frame: Option<Arc<RenderImage>>,
    position: Duration,
    duration: Duration,
    paused: bool,
    waiting: bool,
    /// When the position was last drawn.
    told: Instant,
    _task: Task<()>,
}
pub(super) fn view(source: &MediaSourceRef, cx: &mut App) -> Option<VideoPlayback> {
    let p = cx
        .default_global::<VideoUi>()
        .browser
        .as_ref()
        .filter(|p| &p.source == source)?;
    Some(VideoPlayback::Active {
        position: p.position,
        duration: p.duration,
        paused: p.paused,
        waiting: p.waiting,
        frame: p.frame.clone(),
    })
}
pub(super) fn control(source: &MediaSourceRef, action: &str, value: f64, cx: &mut App) -> bool {
    let ui = cx.default_global::<VideoUi>();
    if ui.browser.as_ref().is_none_or(|p| &p.source != source) {
        return false;
    }
    let _ = video(action, value);
    true
}
pub(super) fn mute(muted: bool) {
    let _ = video("mute", if muted { 1. } else { 0. });
}
pub(super) fn retire(ui: &mut VideoUi) {
    if let Some(old) = ui.browser.take() {
        let _ = video("close", 0.);
        ui.retire(old.frame, old.painted);
    }
}
pub(super) fn release(cx: &mut App) {
    let ui = cx.default_global::<VideoUi>();
    if ui.browser.as_ref().is_some_and(|p| p.paused) {
        ui.put_away = ui.browser.as_ref().map(|p| (p.source.clone(), p.position));
        retire(ui);
    }
}
pub(super) fn start(media: &MediaContent, start: Duration, cx: &mut App) {
    let source = media.source.clone();
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_media_source(source.clone(), diddy_core::FetchFormat::File);
    let ui = cx.default_global::<VideoUi>();
    retire(ui);
    ui.loading.clear();
    ui.failed.remove(&source);
    ui.loading.push(source.clone());
    cx.refresh_windows();
    let pending = cx.spawn(async move |cx| {
        let result = request.await;
        cx.update(|cx| {
            let ui = cx.default_global::<VideoUi>();
            if !ui.loading.contains(&source) {
                return;
            }
            ui.loading.clear();
            let opened = result.and_then(|data| {
                open_video(&data, start.as_secs_f64(), ui.muted)
                    .map_err(|_| anyhow::anyhow!("Cannot open video"))
            });
            if let Err(error) = opened {
                if ui.failed.len() >= MAX_FAILED {
                    ui.failed.clear();
                }
                ui.failed.insert(source, VideoFailure::new(&error, None));
                cx.refresh_windows();
                return;
            }
            crate::track_player::stop_all(cx);
            let task = cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(40))
                        .await;
                    if !cx.update(tick) {
                        break;
                    }
                }
            });
            cx.default_global::<VideoUi>().browser = Some(Player {
                source,
                size: (800, 720),
                painted: false,
                frame: None,
                position: start,
                duration: Duration::ZERO,
                paused: false,
                waiting: true,
                told: Instant::now(),
                _task: task,
            });
            cx.refresh_windows();
        });
    });
    cx.default_global::<VideoUi>().pending_video = Some(pending);
}
fn tick(cx: &mut App) -> bool {
    let ui = cx.default_global::<VideoUi>();
    let Some(player) = ui.browser.as_mut() else {
        return false;
    };
    let data = sample(player.size.0, player.size.1).unwrap_or_default();
    if data.length() < 4 {
        if data.length() == 0 {
            if ui.failed.len() >= MAX_FAILED {
                ui.failed.clear();
            }
            ui.failed
                .insert(player.source.clone(), VideoFailure::Format);
        }
        retire(ui);
        cx.refresh_windows();
        return false;
    }
    let time = |i| {
        Duration::try_from_secs_f64(data.get(i).as_f64().unwrap_or_default()).unwrap_or_default()
    };
    let position = time(0);
    let duration = time(1);
    let paused = data.get(2).is_truthy();
    let waiting = data.get(3).is_truthy();
    let moved = player.position != position;
    // A video that stands moves only by a seek, which no later look would draw.
    let mut changed = player.duration != duration
        || paused != player.paused
        || waiting != player.waiting
        || (moved && (paused || waiting));
    player.position = position;
    player.duration = duration;
    player.paused = paused;
    player.waiting = waiting;
    let mut what = Redraw::Nothing;
    let mut retired = None;
    if data.length() == 7 {
        let old = std::mem::replace(&mut player.frame, image_from_frame(&data, position));
        // What shows the video has to make room for its first picture.
        changed |= old.is_none();
        retired = Some((old, std::mem::take(&mut player.painted)));
        what = Redraw::Frame;
    }
    // The position moves with nearly every look; it is drawn as often as natively.
    let now = Instant::now();
    let mut what = refreshed(what, moved, now - player.told);
    if changed {
        what = Redraw::All;
    }
    if what == Redraw::All {
        player.told = now;
    }
    if let Some((old, painted)) = retired {
        ui.retire(old, painted);
    }
    redraw(what, cx);
    true
}

pub(crate) fn image_from_frame(data: &Array, position: Duration) -> Option<Arc<RenderImage>> {
    let width = data.get(4).as_f64()? as u32;
    let height = data.get(5).as_f64()? as u32;
    // Pixels come only where the browser cannot copy a canvas to the window (`web/frames.js`).
    let pixels = match data.get(6).dyn_into::<HtmlCanvasElement>() {
        Ok(canvas) => return Some(image_on(canvas)),
        Err(other) => other.dyn_into::<Uint8Array>().ok()?,
    };
    let mut bgra = pixels.to_vec();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    to_image(VideoFrame {
        pts: position,
        width,
        height,
        bgra,
    })
}
