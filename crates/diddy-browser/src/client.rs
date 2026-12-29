//! Starts the application in the page.

use std::borrow::Cow;
use std::collections::HashSet;
use std::rc::Rc;

use diddy_core::{AppPaths, Core};
use gpui::App;
use gpui_platform_web::{CanvasFontFallback, WebBackendPreference, WebPlatform};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
pub fn start(homeserver: Option<String>) -> Result<(), JsError> {
    gpui_platform::web_init();
    gpui_platform_web::set_file_paste_handler(diddy_core::chosen_files::hold);
    diddy_core::set_device_display_name("Diddy Web");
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
            load_fonts_on_demand(cx);
            diddy_ui::open_main_window(cx);
        });
    Ok(())
}

/// Loads the font of a script when a text first needs it, and draws again.
fn load_fonts_on_demand(cx: &App) {
    let mut asked = HashSet::new();
    cx.on_missing_glyphs(move |missing, cx| {
        for glyph in missing {
            let Some(path) = crate::scripts::font_for(glyph.grapheme()) else {
                continue;
            };
            if !asked.insert(path.clone()) {
                continue;
            }
            cx.spawn(async move |cx| {
                for attempt in 0.. {
                    match fetch(&path).await {
                        Ok(font) => {
                            cx.update(|cx| {
                                if let Err(error) =
                                    cx.text_system().add_fonts(vec![Cow::Owned(font)])
                                {
                                    log::warn!("cannot use {path}: {error:#}");
                                }
                                cx.refresh_windows();
                            });
                            break;
                        }
                        Err(error) => {
                            let status = error.as_f64().map(|code| code as u16);
                            let Some(delay) = crate::scripts::retry_after(status, attempt) else {
                                log::warn!("cannot load {path}: {error:?}");
                                break;
                            };
                            cx.background_executor().timer(delay).await;
                        }
                    }
                }
            })
            .detach();
        }
    })
    .detach();
}

/// A file of the page's own server.
async fn fetch(path: &str) -> Result<Vec<u8>, JsValue> {
    let window = web_sys::window().ok_or("no window")?;
    let response = JsFuture::from(window.fetch_with_str(path)).await?;
    let response: web_sys::Response = response.dyn_into()?;
    if !response.ok() {
        return Err(response.status().into());
    }
    let bytes = JsFuture::from(response.array_buffer()?).await?;
    Ok(web_sys::js_sys::Uint8Array::new(&bytes).to_vec())
}
