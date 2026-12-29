use crate::plugin_page_model::LogicalRect;
use gpui::Window;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_name=diddyChatPlayer)]
    fn player(url: &str, x: f64, y: f64, w: f64, h: f64) -> Result<(), JsValue>;
}

pub struct Surface(String);
impl Surface {
    pub fn new(url: &str, _: &Window, rect: LogicalRect) -> Result<Self, String> {
        let mut surface = Self(url.into());
        surface.place(rect)?;
        Ok(surface)
    }
    pub fn place(&mut self, r: LogicalRect) -> Result<(), String> {
        player(&self.0, r.x, r.y, r.width, r.height)
            .map_err(|_| "Could not attach the video player".into())
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        let _ = player("", 0., 0., 0., 0.);
    }
}
