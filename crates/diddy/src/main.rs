//! Wiring only: logging, data directory, core, GPUI app, actions and menus.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::process::ExitCode;

use anyhow::Result;
use diddy_cli::instance::{self, Start, Visit, Who};
use diddy_core::{AppPaths, Core};
use gpui::App;

mod commands;
mod desktop;
mod logging;
mod memory;
mod menus;

fn main() -> Result<ExitCode> {
    #[cfg(target_os = "macos")]
    diddy_cli::link::leave_link();
    let args: Vec<_> = std::env::args_os().collect();
    // Not `args()`, which panics on a link that is no UTF-8.
    let words = args.iter().skip(1);
    let words: Vec<_> = words
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // `diddy message send …`: nothing of the app starts for it.
    if diddy_cli::cli::is_command(&words) {
        return Ok(diddy_cli::cli::main(diddy_cli::link::Flavor::App, args));
    }
    // The "Started in" time of the corner indicator counts from here.
    diddy_ui::startup_stats::record_process_start();
    #[cfg(feature = "profiling")]
    diddy_ui::profiling::from_start();
    memory::configure_allocator();
    logging::init();
    // GPUI opens and parses every installed font, which nothing before the first text needs.
    #[cfg(target_os = "linux")]
    gpui_renderer_wgpu::prewarm();
    memory::start_trimming();

    // A separate profile, e.g. to run two instances side by side.
    let root = match std::env::var_os("DIDDY_PROFILE_DIR") {
        Some(dir) => AppPaths::in_dir(dir),
        None => AppPaths::from_system()?,
    };
    let args = diddy_ui::launch_arguments(words);
    diddy_ui::startup_stats::read_arguments(&args);
    // A second start on the same profile shows the running Diddy instead.
    let instance = match instance::claim(root.root_dir(), Who::App(&args)) {
        Ok(Start::Handed) => {
            tracing::info!("Forwarded launch to the running Diddy instance");
            return Ok(ExitCode::SUCCESS);
        }
        Ok(Start::TooLarge) => {
            anyhow::bail!(
                "launch request exceeds the {}-byte limit for forwarding to the running Diddy",
                instance::MAX_REQUEST_BYTES
            );
        }
        Ok(Start::Busy) => {
            anyhow::bail!("another Diddy has this profile and does not answer");
        }
        Ok(Start::First(listener, token)) => Some((listener, token)),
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
    core.preload();

    let instance_dir = root.root_dir().to_path_buf();
    let platform = diddy_ui::keep_text_layouts(gpui_platform::current_platform(false));
    let app = gpui::Application::with_platform(platform).with_assets(diddy_ui::DiddyAssets);
    let (starts, received) = async_channel::unbounded();
    #[cfg(target_os = "macos")]
    {
        app.on_reopen(diddy_ui::show_main_window);
        // How macOS opens a link, in place of an argument.
        let starts = starts.clone();
        app.on_open_urls(move |urls| {
            let _ = starts.try_send(diddy_ui::launch_arguments(urls));
        });
    }
    app.run(move |cx: &mut App| {
        cx.set_global(audio);
        // Before the first event of an account.
        let commands = commands::init(cx);
        diddy_ui::init(core, events, settings_file, window_state_file, cx);
        menus::install(cx);
        if let Some((listener, token)) = instance {
            instance::serve(listener, token.clone(), false, move |visit| match visit {
                Visit::Start(args) => {
                    let _ = starts.send_blocking(args);
                }
                Visit::Control(stream) => commands.talk(stream),
            });
            // GPUI may end the process inside `quit` (macOS), so this does
            // not wait for `run` to return.
            let dir = instance_dir.clone();
            cx.on_app_quit(move |_| {
                instance::release(&dir, &token);
                async {}
            })
            .detach();
        }
        memory::trim_after_last_window(cx);
        diddy_ui::open_main_window(cx);
        diddy_ui::outside_link_launch(&args, cx);
        answer_starts(received, cx);
        desktop::init(cx);
        cx.activate(true);
    });
    Ok(ExitCode::SUCCESS)
}

/// Does what later starts ask of this Diddy: follow a link, or a dictation command without showing
/// anything. Any other raises the window.
fn answer_starts(starts: async_channel::Receiver<Vec<String>>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(args) = starts.recv().await {
            cx.update(|cx| {
                if !diddy_ui::outside_link_launch(&args, cx)
                    && !diddy_ui::agent_voice_launch(&args, cx)
                {
                    diddy_ui::show_main_window(cx);
                }
            });
        }
    })
    .detach();
}
