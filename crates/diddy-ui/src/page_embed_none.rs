//! Platforms without a webview that Diddy can host (Linux): a plugin's page opens in the browser.
//! Same interface as the real one so that the callers need no `cfg`.

use gpui::Window;

use crate::plugin_page_model::LogicalRect;

#[derive(Default)]
pub struct Embedded;

impl Embedded {
    pub fn show(
        &mut self,
        _: &Window,
        _: &str,
        _: LogicalRect,
        _: impl Fn(String) -> bool + 'static,
    ) -> Result<(), String> {
        Err(diddy_i18n::t!("this platform has no embedded player").to_owned())
    }

    pub fn hide(&mut self) {}

    pub fn destroy(&mut self) {}
}
