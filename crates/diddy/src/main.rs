//! Wiring only: logging, data directory, core, GPUI app, actions and menus.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use anyhow::Result;
use diddy_core::{AppPaths, Core};
use diddy_ui::OpenSettings;
use gpui::{App, KeyBinding, Menu, MenuItem, actions};

mod desktop;
mod logging;

actions!(diddy, [Quit]);

fn main() -> Result<()> {
    logging::init();

    // A separate profile, e.g. to run two instances side by side.
    let root = match std::env::var_os("DIDDY_PROFILE_DIR") {
        Some(dir) => AppPaths::in_dir(dir),
        None => AppPaths::from_system()?,
    };
    // The account that was open last; see `diddy_core::accounts`.
    let paths = diddy_core::accounts::startup_paths(&root);
    tracing::info!(
        data = %root.data_dir().display(),
        account = paths.account_id(),
        "starting Diddy"
    );

    // Settings and the soundboard are app-wide, not per account.
    let settings_file = root.settings_file();
    let window_state_file = root.window_state_file();
    let audio = diddy_ui::audio::Audio::new(root.data_dir());
    let (core, events) = Core::new(paths)?;

    let app = gpui_platform::application().with_assets(diddy_ui::DiddyAssets);
    #[cfg(target_os = "macos")]
    app.on_reopen(diddy_ui::show_main_window);
    app.run(move |cx: &mut App| {
        cx.set_global(audio);
        diddy_ui::init(core, events, settings_file, window_state_file, cx);
        install_actions(cx);
        diddy_ui::open_main_window(cx);
        desktop::init(cx);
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
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-,", OpenSettings, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-,", OpenSettings, None),
    ]);
    // Only macOS shows an application menu.
    cx.set_menus(vec![Menu {
        name: "Diddy".into(),
        items: vec![
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit Diddy", Quit),
        ],
        disabled: false,
    }]);
}
