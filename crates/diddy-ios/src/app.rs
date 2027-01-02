use diddy_core::log_filter::HideAuthChallenges;
use diddy_core::{AppPaths, Core};
use gpui::AppLifecyclePhase;
use gpui_platform_ios::StatusBarContentStyle;
use tracing_subscriber::filter::FilterExt as _;
use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::{background, form_fields, system};

/// Where a test wants the log, whose app has no console.
fn test_log() -> Option<std::fs::File> {
    if !cfg!(feature = "test-control") {
        return None;
    }
    let path = std::env::var_os("DIDDY_TEST_LOG")?;
    let mut file = std::fs::OpenOptions::new();
    file.create(true).append(true).open(path).ok()
}

/// A test starts with the settings it wants, and without the introductions of a first start.
#[cfg(feature = "test-control")]
fn settings_for_test(root: &AppPaths) {
    let Ok(settings) = std::env::var("DIDDY_TEST_SETTINGS") else {
        return;
    };
    let _ = std::fs::create_dir_all(root.data_dir());
    let guide = (root.data_dir().join("onboarding.json"), r#"{"done":true}"#);
    let settings = (root.settings_file(), settings.as_str());
    let first = (!settings.0.exists()).then_some(settings);
    for (file, text) in [Some(guide), first].into_iter().flatten() {
        if let Err(err) = std::fs::write(&file, text) {
            tracing::error!("{}: {err}", file.display());
        }
    }
}

pub fn run() {
    // Shown by Xcode, Console and `xtool` while the phone is connected.
    diddy_core::set_device_display_name("Diddy iOS");
    diddy_ui::keychain::install();
    let filter = tracing_subscriber::EnvFilter::new("info").and(HideAuthChallenges);
    let log = tracing_subscriber::fmt::layer().with_ansi(false);
    let registry = tracing_subscriber::registry();
    match test_log() {
        Some(file) => registry
            .with(
                log.with_writer(std::sync::Mutex::new(file))
                    .with_filter(filter),
            )
            .init(),
        None => registry.with(log.with_filter(filter)).init(),
    }
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("PANIC: {info}");
        print(info);
    }));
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
    core.preload();
    #[cfg(feature = "test-control")]
    settings_for_test(&root);
    if let Err(err) = crate::audio::prepare(crate::sound::Sound::default()) {
        tracing::warn!("playback may have no sound: {err}");
    }
    diddy_audio::on_capture_release(crate::audio::capture_released);
    diddy_audio::devices::set_microphone_activation(crate::audio::activate);
    background::before_launch();
    let platform = diddy_ui::keep_text_layouts(gpui_platform::current_platform(false));
    let app = gpui::Application::with_platform(platform).with_assets(diddy_ui::DiddyAssets);
    let (opened, links) = async_channel::unbounded();
    app.on_open_urls(move |urls| {
        let _ = opened.try_send(diddy_ui::launch_arguments(urls));
    });
    app.run(move |cx| {
        cx.set_global(diddy_ui::audio::Audio::new(root.data_dir()));
        // Before the settings are read: some of them are the system's.
        cx.set_global(system::native());
        cx.set_global(crate::share::sharing());
        form_fields::init(cx);
        if let Some(folder) = system::sound_folder() {
            cx.set_global(diddy_ui::phone_alerts::SoundFolder(folder));
        }
        cx.set_global(diddy_ui::AskForScreen(system::ask_for_screen));
        cx.set_global(diddy_ui::PhotoLibrary(|several| {
            let picked = gpui_platform_ios::ios::pick_photos(several);
            Box::pin(async move { picked.await.unwrap_or(Ok(None)) })
        }));
        let phone = core.clone();
        cx.on_app_lifecycle(move |phase, _| {
            if matches!(phase, AppLifecyclePhase::Active) {
                crate::orientation::look();
            }
            // The camera pauses there; the computer this phone works for shows it.
            phone.set_in_background(matches!(phase, AppLifecyclePhase::Background));
        })
        .detach();
        #[cfg(feature = "test-control")]
        if let Ok(server) = std::env::var("DIDDY_TEST_HOMESERVER") {
            cx.set_global(diddy_ui::DefaultHomeserver(server));
        }
        diddy_ui::init(
            core,
            events,
            root.settings_file(),
            root.window_state_file(),
            cx,
        );
        background::init(cx);
        diddy_ui::open_main_window(cx);
        crate::orientation::follow();
        cx.spawn(async move |cx| {
            while let Ok(args) = links.recv().await {
                cx.update(|cx| diddy_ui::outside_link_launch(&args, cx));
            }
        })
        .detach();
        diddy_ui::follow_theme(cx, |dark| {
            gpui_platform_ios::ios::set_status_bar_style(if dark {
                StatusBarContentStyle::Light
            } else {
                StatusBarContentStyle::Dark
            });
        });
    });
}
