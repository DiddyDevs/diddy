//! The page itself lives as long as its PageServer. Only its placement changes.
use crate::plugin_page_model::LogicalRect;
use gpui::Window;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name=diddyPagePlace)]
    fn place(id: &str, x: f64, y: f64, w: f64, h: f64);
}

#[derive(Default)]
pub struct Embedded(Option<String>);
impl Embedded {
    pub fn show(
        &mut self,
        _: &Window,
        id: &str,
        rect: LogicalRect,
        _: impl Fn(String) -> bool + 'static,
    ) -> Result<(), String> {
        if self.0.as_deref() != Some(id) {
            self.hide();
            self.0 = Some(id.to_owned());
        }
        place(id, rect.x, rect.y, rect.width, rect.height);
        Ok(())
    }
    pub fn hide(&mut self) {
        if let Some(id) = self.0.take() {
            place(&id, 0., 0., 0., 0.);
        }
    }
    pub fn destroy(&mut self) {
        self.hide();
    }
}
