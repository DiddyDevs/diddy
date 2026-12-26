//! Wiring only: logging, data directory, core, GPUI app, actions and menus.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use anyhow::Result;
use diddy_core::{AppPaths, Core};
use diddy_ui::OpenSettings;
use gpui::{App, KeyBinding, Menu, MenuItem, actions};

mod desktop;
mod logging;
mod memory;
mod single_instance;

actions!(diddy, [Quit]);

fn main() -> Result<()> {
    // The "Started in" time of the corner indicator counts from here.
    diddy_ui::startup_stats::record_process_start();
    memory::configure_allocator();
    logging::init();
    memory::start_trimming();

    // A separate profile, e.g. to run two instances side by side.
    let root = match std::env::var_os("DIDDY_PROFILE_DIR") {
        Some(dir) => AppPaths::in_dir(dir),
        None => AppPaths::from_system()?,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    diddy_ui::startup_stats::read_arguments(&args);
    // A second start on the same profile shows the running Diddy instead.
    let instance = match single_instance::claim(root.root_dir(), &args) {
        Ok(single_instance::Start::Handed) => {
            tracing::info!("Forwarded launch to the running Diddy instance");
            return Ok(());
        }
        Ok(single_instance::Start::Busy) => {
            anyhow::bail!("another Diddy has this profile and does not answer");
        }
        Ok(single_instance::Start::First(listener, token)) => Some((listener, token)),
        Err(err) => {
            tracing::warn!(%err, "could not check for a running Diddy");
            None
        }
    };

    // The account that was open last; see `diddy_core::accounts`.
    let paths = diddy_core::accounts::startup_paths(&root);
    tracing::info!(
        data = %root.data_dir().display(),
        account = paths.account_id(),
        "starting Diddy"
    );

    // Settings and the soundboard are app-wide, not per account.
    diddy_ui::keychain::install();
    let settings_file = root.settings_file();
    let window_state_file = root.window_state_file();
    let audio = diddy_ui::audio::Audio::new(root.data_dir());
    let (core, events) = Core::new(paths)?;

    let instance_dir = root.root_dir().to_path_buf();
    let app = gpui_platform::application().with_assets(diddy_ui::DiddyAssets);
    #[cfg(target_os = "macos")]
    app.on_reopen(diddy_ui::show_main_window);
    app.run(move |cx: &mut App| {
        cx.set_global(audio);
        diddy_ui::init(core, events, settings_file, window_state_file, cx);
        install_actions(cx);
        if let Some((listener, token)) = instance {
            show_on_second_start(listener, token.clone(), cx);
            // GPUI may end the process inside `quit` (macOS), so this does
            // not wait for `run` to return.
            let dir = instance_dir.clone();
            cx.on_app_quit(move |_| {
                single_instance::release(&dir, &token);
                async {}
            })
            .detach();
        }
        memory::trim_after_last_window(cx);
        diddy_ui::open_main_window(cx);
        desktop::init(cx);
        cx.activate(true);
    });
    Ok(())
}

/// Forward dictation commands silently. Other launches raise the window.
fn show_on_second_start(listener: std::net::TcpListener, token: String, cx: &mut App) {
    let (starts, received) = async_channel::unbounded();
    single_instance::serve(listener, token, move |args| {
        let _ = starts.send_blocking(args);
    });
    cx.spawn(async move |cx| {
        while let Ok(args) = received.recv().await {
            cx.update(|cx| {
                if !diddy_ui::agent_voice_launch(&args, cx) {
                    diddy_ui::show_main_window(cx);
                }
            });
        }
    })
    .detach();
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
        name: diddy_i18n::t!("Diddy").into(),
        items: vec![
            MenuItem::action(diddy_i18n::t!("Settings…"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(diddy_i18n::t!("Quit Diddy"), Quit),
        ],
        disabled: false,
    }]);
}
