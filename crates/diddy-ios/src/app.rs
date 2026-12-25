use diddy_core::{AppPaths, Core};
use gpui::AppLifecyclePhase;
use gpui_platform_ios::StatusBarContentStyle;

use crate::system;

pub fn run() {
    // Shown by Xcode, Console and `xtool` while the phone is connected.
    diddy_core::set_device_display_name("Diddy iOS");
    diddy_ui::keychain::install();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info"))
        .with_ansi(false)
        .init();
    let started = AppPaths::from_system().and_then(|root| {
        let paths = diddy_core::accounts::startup_paths(&root);
        Ok((root, Core::new(paths)?))
    });
    let (root, (core, events)) = match started {
        Ok(started) => started,
        Err(err) => {
            tracing::error!("Diddy could not start: {err:#}");
            return;
        }
    };
    if let Err(err) = system::prepare_sound() {
        tracing::warn!("calls may have no sound: {err}");
    }
    gpui_platform::application()
        .with_assets(diddy_ui::DiddyAssets)
        .run(move |cx| {
            cx.set_global(diddy_ui::audio::Audio::new(root.data_dir()));
            // Before the settings are read: some of them are the system's.
            cx.set_global(system::native());
            cx.set_global(crate::share::sharing());
            system::fill_credentials(cx);
            cx.set_global(diddy_ui::AskForScreen(system::ask_for_screen));
            cx.set_global(diddy_ui::PhotoLibrary(|several| {
                let picked = gpui_platform_ios::ios::pick_photos(several);
                Box::pin(async move { picked.await.unwrap_or(Ok(None)) })
            }));
            let phone = core.clone();
            cx.on_app_lifecycle(move |phase, _| {
                // The camera pauses there; the computer this phone works for shows it.
                phone.set_in_background(matches!(phase, AppLifecyclePhase::Background));
            })
            .detach();
            diddy_ui::init(
                core,
                events,
                root.settings_file(),
                root.window_state_file(),
                cx,
            );
            diddy_ui::open_main_window(cx);
            diddy_ui::follow_theme(cx, |dark| {
                gpui_platform_ios::ios::set_status_bar_style(if dark {
                    StatusBarContentStyle::Light
                } else {
                    StatusBarContentStyle::Dark
                });
            });
        });
}
