//! A looping background has its own decoder and playback controls, independent
//! of the video playing in the timeline.
use super::BackdropView;
use crate::background_model::AppBackground;
use crate::video_player::browser::image_from_frame;
use gpui::{Context, RenderImage, Task, Window};
use std::{sync::Arc, time::Duration};
use wasm_bindgen::prelude::*;
use web_sys::js_sys::Array;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_name=diddyOpenBackdrop)]
    fn open(data: &[u8]) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name=diddyCloseBackdrop)]
    fn close(media: &JsValue);
    #[wasm_bindgen(js_name=diddyRunBackdrop)]
    fn play(media: &JsValue, active: bool, volume: f32);
    #[wasm_bindgen(catch,js_name=diddyBackdropFrame)]
    fn sample(media: &JsValue) -> Result<Array, JsValue>;
}
struct Player(JsValue);
impl Drop for Player {
    fn drop(&mut self) {
        close(&self.0)
    }
}
pub(super) struct Video {
    path: String,
    frame: Option<Arc<RenderImage>>,
    player: Option<Player>,
    _load: Task<()>,
    ticker: Option<Task<()>>,
}
impl Video {
    pub(super) fn into_frame(self) -> Option<Arc<RenderImage>> {
        self.frame
    }
}
impl BackdropView {
    pub(super) fn video_frame(
        &mut self,
        chosen: &AppBackground,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if self.video.as_ref().map(|v| &v.path) != chosen.video.as_ref() {
            if let Some(frame) = self.video.take().and_then(Video::into_frame) {
                let _ = window.drop_image(frame);
            }
            super::clear_file_error(cx);
            let path = chosen.video.clone()?;
            let source = path.clone();
            let load = cx.spawn(async move |this, cx| {
                let data = diddy_core::chosen_files::background::read(&source).await;
                let _ = this.update(cx, |this, cx| {
                    let Some(video) = &mut this.video else { return };
                    video.player = data
                        .ok()
                        .filter(|data| data.len() <= 128 * 1024 * 1024)
                        .and_then(|b| open(&b).ok())
                        .map(Player);
                    if video.player.is_none() {
                        super::set_file_error(
                            &video.path,
                            "Cannot open the background video.".into(),
                            cx,
                        );
                    }
                    cx.notify();
                });
            });
            self.video = Some(Video {
                path,
                frame: None,
                player: None,
                _load: load,
                ticker: None,
            });
        }
        let video = self.video.as_mut()?;
        let player = video.player.as_ref()?;
        let active = window.is_window_active();
        play(&player.0, active, self.volume);
        if !active {
            video.ticker = None
        } else if video.ticker.is_none() {
            video.ticker = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    if !matches!(
                        this.update_in(cx, |this, window, cx| {
                            let Some(video) = &mut this.video else {
                                return false;
                            };
                            let Some(player) = &video.player else {
                                return false;
                            };
                            let data = sample(&player.0).unwrap_or_default();
                            if data.length() == 0 {
                                video.player = None;
                                super::set_file_error(
                                    &video.path,
                                    "Cannot play the background video.".into(),
                                    cx,
                                );
                                return false;
                            }
                            if let Some(frame) = image_from_frame(&data, Duration::ZERO) {
                                if let Some(old) = video.frame.replace(frame) {
                                    let _ = window.drop_image(old);
                                }
                                cx.notify();
                            }
                            true
                        }),
                        Ok(true)
                    ) {
                        break;
                    }
                }
            }));
        }
        video.frame.clone()
    }
}
