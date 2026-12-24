//! Browser entry point for the same GPUI application as the desktop binary.
#![cfg(target_family = "wasm")]

use diddy_core::{AppPaths, Core};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn start(homeserver: Option<String>) -> Result<(), JsError> {
    gpui_platform::web_init();
    let root = AppPaths::in_dir("/diddy");
    let paths = diddy_core::accounts::startup_paths(&root);
    let (core, events) = Core::new(paths).map_err(|error| JsError::new(&error.to_string()))?;
    gpui_platform::single_threaded_web()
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
