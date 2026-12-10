//! GPUI front end. Views read [`AppState`] and call commands on
//! [`diddy_core::Core`]; this crate never sees matrix-sdk types.

pub mod assets;
pub mod audio;
mod call_state;
pub mod components;
mod desktop;
pub mod emoji;
pub mod explore_model;
pub mod icons;
mod idle;
mod images;
pub mod inbox_model;
mod licenses;
mod media_cache;
pub mod media_model;
pub mod membership_model;
pub mod message_model;
pub mod profile_model;
pub mod rail;
pub mod rich_text;
mod saved_store;
pub mod search_model;
pub mod settings;
pub mod space_model;
pub mod state;
pub mod theme;
mod theme_data;
pub mod timeline_model;
pub mod views;

use std::path::PathBuf;

use diddy_core::{Core, CoreEvent};
use gpui::prelude::*;
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};

pub use assets::DiddyAssets;
pub use state::AppState;
pub use views::{OpenConnections, OpenSettings};

/// Wayland `app_id`, desktop file name and bundle identifier.
pub const APP_ID: &str = "app.diddy.Diddy";

/// Call once before opening the first window. `settings_file` is where the
/// preferences are read from and written to.
pub fn init(
    core: Core,
    events: async_channel::Receiver<CoreEvent>,
    settings_file: PathBuf,
    cx: &mut App,
) {
    assets::register_fonts(cx);
    settings::init(settings_file, cx);
    core.initialize_call_devices(settings::current(cx).call_devices);
    theme::init(cx);
    components::init(cx);
    // Anywhere in the app, like the previous client's Mod+K.
    cx.bind_keys([gpui::KeyBinding::new(
        "secondary-k",
        views::ToggleQuickSearch,
        None,
    )]);
    apply_settings_to_core(&core, &settings::current(cx));
    apply_settings_to_audio(&settings::current(cx), cx);
    timeline_model::set_24_hour_clock(settings::current(cx).hour24_clock);
    cx.observe(&settings::store(cx), move |store, cx| {
        timeline_model::set_24_hour_clock(store.read(cx).settings().hour24_clock);
        apply_settings_to_audio(store.read(cx).settings(), cx);
        // The core of the account on screen, which changes on switching.
        if let Some(state) = cx.try_global::<state::GlobalAppState>() {
            let state = state.0.read(cx);
            apply_settings_to_core(state.core(), store.read(cx).settings());
            // Turning notifications off silences a call that is ringing.
            state.sync_ringing(cx);
        }
    })
    .detach();
    let state = cx.new(|cx| AppState::new(core, events, cx));
    cx.set_global(state::GlobalAppState(state));
    desktop::init(cx);
    idle::init(cx);
    leave_call_on_quit(cx);
}

/// Removes our call membership right away on quit instead of letting it expire.
fn leave_call_on_quit(cx: &mut App) {
    cx.on_app_quit(|cx| {
        let leave = AppState::global(cx).read(cx).core().leave_call();
        async move {
            let _ = leave.await;
        }
    })
    .detach();
}

pub fn open_main_window(cx: &mut App) {
    let title = desktop::window_title(AppState::global(cx).read(cx).unread_total());
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1280.), px(800.)),
            cx,
        ))),
        window_min_size: Some(size(px(720.), px(480.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        theme::follow_system_appearance(window);
        cx.new(|cx| views::DiddyRoot::new(window, cx))
    })
    .detach_and_log_err(cx);
}

pub fn show_main_window(cx: &mut App) {
    if let Some(window) = cx.windows().first() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    } else {
        open_main_window(cx);
    }
    cx.activate(true);
}

/// Settings the core enforces itself, pushed again after every change and to
/// the core of every account switched to.
pub(crate) fn apply_settings_to_core(core: &Core, settings: &diddy_core::settings::Settings) {
    core.set_notifications_enabled(settings.show_notifications);
    core.set_privacy(
        settings.send_typing_notifications,
        settings.send_read_receipts,
    );
    core.set_update_checks(settings.check_updates_at_start);
    core.set_show_options_rooms(settings.developer_tools);
}

fn apply_settings_to_audio(settings: &diddy_core::settings::Settings, cx: &App) {
    if let Some(audio) = cx.try_global::<audio::Audio>() {
        audio.player.set_config(audio::config_for(settings));
    }
}
