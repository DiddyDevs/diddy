//! Browser entry point for the same GPUI application as the desktop binary.
#![cfg(target_family = "wasm")]

use std::rc::Rc;

use diddy_core::{AppPaths, Core};
use gpui_platform_web::{CanvasFontFallback, WebBackendPreference, WebPlatform};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn start(homeserver: Option<String>) -> Result<(), JsError> {
    gpui_platform::web_init();
    let root = AppPaths::in_dir("/diddy");
    let paths = diddy_core::accounts::startup_paths(&root);
    let (core, events) = Core::new(paths).map_err(|error| JsError::new(&error.to_string()))?;
    // What `gpui_platform::single_threaded_web` makes, but Chinese, Japanese and
    // Korean are drawn with the fonts of the browser as well, not only emoji.
    // The bundled fonts have no glyphs for them.
    let platform = Rc::new(WebPlatform::new_with_backend_and_font_fallback(
        false,
        WebBackendPreference::Auto,
        CanvasFontFallback::EmojiAndCjk,
    ));
    gpui::Application::with_platform(platform)
        .with_assets(diddy_ui::DiddyAssets)
        .run(move |cx| {
            cx.set_global(diddy_ui::audio::Audio::new(root.data_dir()));
            if let Some(server) = homeserver {
                cx.set_global(diddy_ui::DefaultHomeserver(server));
            }
            diddy_ui::init(
                core,
                events,
                root.settings_file(),
                root.window_state_file(),
                cx,
            );
            diddy_ui::open_main_window(cx);
        });
    Ok(())
}
