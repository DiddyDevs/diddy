//! Wiring only: logging, data directory, core, GPUI app, actions and menus.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use anyhow::Result;
use diddy_core::{AppPaths, Core};
use gpui::{App, KeyBinding, Menu, MenuItem, actions};
use tracing_subscriber::EnvFilter;

actions!(diddy, [Quit]);

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("DIDDY_LOG")
                .unwrap_or_else(|_| EnvFilter::new("info,matrix_sdk=warn,matrix_sdk_ui=warn")),
        )
        .init();

    // A separate profile, e.g. to run two accounts side by side.
    let paths = match std::env::var_os("DIDDY_PROFILE_DIR") {
        Some(dir) => AppPaths::in_dir(dir),
        None => AppPaths::from_system()?,
    };
    tracing::info!(data = %paths.data_dir().display(), "starting Diddy");

    let audio = diddy_ui::audio::Audio::new(paths.data_dir());
    let (core, events) = Core::new(paths)?;

    gpui_platform::application()
        .with_assets(diddy_ui::DiddyAssets)
        .run(move |cx: &mut App| {
            cx.set_global(audio);
            diddy_ui::init(core, events, cx);
            install_actions(cx);
            diddy_ui::open_main_window(cx);
            cx.activate(true);
        });
    Ok(())
}

fn install_actions(cx: &mut App) {
    cx.on_action(|_: &Quit, cx: &mut App| cx.quit());
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-q", Quit, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
    // Only macOS shows an application menu.
    cx.set_menus(vec![Menu {
        name: "Diddy".into(),
        items: vec![MenuItem::action("Quit Diddy", Quit)],
        disabled: false,
    }]);
    #[cfg(not(target_os = "macos"))]
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
}
