//! GPUI front end. Views read [`AppState`] and call commands on
//! [`diddy_core::Core`]; this crate never sees matrix-sdk types.

mod account_start_model;
mod agent_voice;
mod alert_files;
mod animations;
mod apng;
pub mod app_icon;
pub mod assets;
pub mod audio;
mod audio_model;
#[cfg(not(target_family = "wasm"))]
pub mod automation;
mod avatar_film_model;
pub mod avatar_motion_model;
pub mod background_model;
#[cfg(target_family = "wasm")]
mod browser_access;
#[cfg(any(target_family = "wasm", test))]
mod browser_alerts_model;
#[cfg(target_family = "wasm")]
mod browser_drop;
#[cfg(any(target_family = "wasm", test))]
mod browser_history_model;
#[cfg(target_family = "wasm")]
mod browser_notifications;
mod call_people_model;
mod call_state;
mod call_volume_model;
#[cfg(any(target_family = "wasm", target_os = "linux", test))]
mod canvas_image;
mod companion;
mod companion_model;
pub mod components;
mod copy_picture;
pub mod create_model;
mod custom_theme_model;
mod decor_picker_model;
mod desktop;
mod download_mark;
mod drawn_rows_model;
pub mod emoji;
mod emoji_font_model;
pub mod explore_model;
mod failed_action;
mod film_model;
mod hidden_window;
pub mod home_model;
pub mod icons;
mod identity_reset_model;
mod idle;
mod image_pos_model;
mod images;
pub mod inbox_model;
pub mod jump_to_time_model;
mod kept_lines;
/// The credential store of the system, which the app installs before the first session is read.
#[cfg(not(target_family = "wasm"))]
pub use diddy_keychain as keychain;
pub use kept_lines::keep_text_layouts;
mod chat_player;
mod keep_awake;
mod language_model;
mod licenses;
mod link_cache;
pub mod link_card_model;
#[cfg(target_os = "linux")]
mod linux_notifications;
pub mod list_menu;
mod load_more_model;
pub mod lobby_model;
mod lost_stores;
pub mod media_budget;
mod media_cache;
#[cfg(not(target_family = "wasm"))]
mod media_decoder;
#[cfg(target_family = "wasm")]
#[path = "browser_media_decoder.rs"]
mod media_decoder;
pub mod media_model;
pub mod members_page_model;
pub mod membership_model;
mod memory_report;
mod message_hover_model;
mod message_menu_model;
pub mod message_model;
mod messenger_model;
mod moving_layer_model;
mod myinstants_model;
mod name_search;
pub mod name_style_model;
mod nameplate_video;
mod nameplate_video_model;
pub mod native;
pub mod onboarding_profile_model;
mod originals;
mod outside_link_model;
mod pdf_model;
mod pdf_render;
pub mod phone_alerts;
mod phone_alerts_model;
mod phone_model;
mod phone_theme;
mod plugin_calls;
mod plugin_page;
mod plugin_page_model;
mod plugins;
mod preview_shrink;
pub mod profile_card_model;
pub mod profile_editor_model;
pub mod profile_model;
mod profile_sharing_model;
pub use agent_voice::agent_voice_launch;
pub use outside_link_model::launch_arguments;
mod last_place_model;
mod people_search_model;
mod picture_retry;
mod picture_retry_model;
mod picture_turn;
mod presence_watch;
mod profile_cache_model;
#[cfg(feature = "profiling")]
pub mod profiling;
mod push_to_talk;
mod push_to_talk_model;
pub mod rail;
pub mod rail_tiles;
mod read_request_model;
mod recency;
mod register_form_model;
mod retention_model;
pub mod rich_text;
mod room_activity_model;
mod room_files_model;
pub mod room_list_rows;
mod room_loading_model;
mod room_preview;
mod room_upgrade_model;
mod saved_store;
pub mod search_model;
pub mod send_later_model;
mod sender_model;
pub mod settings;
mod settings_sync;
mod shortcuts_model;
mod soundboard_hotkeys;
mod soundboard_hotkeys_model;
mod soundboard_player;
mod soundboard_sync;
mod space_access_model;
mod space_auto_join;
pub mod space_model;
pub mod space_order;
mod spelling;
pub mod startup_dialogs_model;
pub mod startup_stats;
pub mod state;
pub mod state_rows_model;
mod system_hotkeys;
mod tapped_model;
#[cfg(feature = "test-control")]
mod test_control;
pub mod theme;
mod theme_choice_model;
mod theme_colors;
mod theme_data;
mod thread_composer_model;
pub mod timeline_model;
mod toast_model;
mod track_player;
mod unread_line_model;
mod unsaved_edit_model;
mod unseen_model;
mod unsent_model;
mod unwatched;
mod update_model;
mod verification_model;
mod verification_prompt_model;
mod video_model;
mod video_player;
mod viewer_gallery_model;
pub mod views;
mod visits_model;
mod waiting;
mod waiting_room_model;
mod wake;
mod warm_rooms_model;
mod watchers;
mod window_blur;
mod window_bounds;
mod withdraw_model;

use std::path::PathBuf;

use diddy_core::settings::FONT_SCALE_DEFAULT;
use diddy_core::{Core, CoreEvent};
use gpui::prelude::*;
use gpui::{App, WindowOptions};

use room_list_rows::Step;
use visits_model::Direction;

pub use assets::DiddyAssets;
pub use state::AppState;
pub use views::{OpenConnections, OpenSettings};
pub use window_bounds::close_window;

gpui::actions!(
    diddy,
    [
        /// Goes to where the user was before.
        GoBack,
        /// Undoes [`GoBack`].
        GoForward,
        /// Makes all text a step larger.
        LargerText,
        /// Makes all text a step smaller.
        SmallerText,
        /// Puts the text back to its normal size.
        ResetText
    ]
);

/// Wayland `app_id`, desktop file name and bundle identifier.
pub const APP_ID: &str = "app.diddy.Diddy";

/// Call once before opening the first window. `settings_file` is where the
/// preferences are read from and written to, `window_state_file` where the
/// main window's size and position are kept.
pub fn init(
    core: Core,
    events: async_channel::Receiver<CoreEvent>,
    settings_file: PathBuf,
    window_state_file: PathBuf,
    cx: &mut App,
) {
    assets::register_fonts(cx);
    let spelling_file = settings_file.with_file_name(diddy_spell::personal::FILE_NAME);
    settings::init(settings_file, cx);
    // Before the first window, so it opens in the chosen language.
    core.load_language_files();
    diddy_i18n::select(&settings::get(cx).language);
    startup_stats::init(cx);
    lost_stores::init(cx);
    spelling::init(spelling_file, cx);
    window_bounds::init(window_state_file, cx);
    core.initialize_call_devices(settings::get(cx).call_devices.clone());
    theme::init(cx);
    components::init(cx);
    views::bind_composer_keys(cx);
    views::bind_call_keys(cx);
    cx.bind_keys(key_bindings());
    rich_text::bind_keys(cx);
    // With nothing focused, a key goes to the window's outermost element
    // only, which is not the one with the root's action listeners.
    cx.on_action(|_: &views::ToggleQuickSearch, cx| {
        if let Some(window) = main_window(cx) {
            // The window is busy with this key event until it returns.
            cx.defer(move |cx| {
                let _ = window.update(cx, |root, window, cx| root.toggle_quick_search(window, cx));
            });
        }
    });
    cx.on_action(|_: &views::FindMessages, cx| {
        in_rooms(cx, |root, window, cx| root.find_messages(window, cx))
    });
    cx.on_action(|_: &views::NextRoom, cx| step_room(Step::Next, cx));
    cx.on_action(|_: &views::PreviousRoom, cx| step_room(Step::Previous, cx));
    cx.on_action(|_: &views::NextUnreadRoom, cx| step_room(Step::NextUnread, cx));
    cx.on_action(|_: &views::PreviousUnreadRoom, cx| step_room(Step::PreviousUnread, cx));
    cx.on_action(|_: &GoBack, cx| travel(Direction::Back, cx));
    cx.on_action(|_: &GoForward, cx| travel(Direction::Forward, cx));
    cx.on_action(|_: &LargerText, cx| {
        change_text_size(|scale| settings::step_font_scale(scale, true), cx)
    });
    cx.on_action(|_: &SmallerText, cx| {
        change_text_size(|scale| settings::step_font_scale(scale, false), cx)
    });
    cx.on_action(|_: &ResetText, cx| change_text_size(|_| FONT_SCALE_DEFAULT, cx));
    // As for the quick switcher: with nothing focused the root does not hear it.
    cx.on_action(|_: &views::OpenShortcuts, cx| {
        if let Some(window) = main_window(cx) {
            cx.defer(move |cx| {
                let _ = window.update(cx, |root, window, cx| root.open_shortcuts(window, cx));
            });
        }
    });
    apply_settings_to_core(&core, &settings::current(cx), true);
    apply_settings_to_audio(&settings::current(cx), cx);
    timeline_model::set_24_hour_clock(settings::hour24(cx));
    timeline_model::set_date_format(&settings::get(cx).date_format);
    let mut language = settings::get(cx).language.clone();
    cx.observe(&settings::store(cx), move |store, cx| {
        if store.read(cx).settings().language != language {
            language = store.read(cx).settings().language.clone();
            settings::apply_language(cx);
        }
        timeline_model::set_24_hour_clock(settings::hour24(cx));
        timeline_model::set_date_format(&store.read(cx).settings().date_format);
        apply_settings_to_audio(store.read(cx).settings(), cx);
        // The cores of the account on screen and of those in the background.
        if let Some(state) = cx.try_global::<state::GlobalAppState>() {
            let state = state.0.read(cx);
            state.apply_settings_to_cores(store.read(cx).settings());
            // Turning notifications off silences a call that is ringing.
            state.sync_ringing(cx);
        }
    })
    .detach();
    let plugin_dir = core.data_dir().join("plugins");
    let state = cx.new(|cx| AppState::new(core, events, cx));
    cx.set_global(state::GlobalAppState(state));
    #[cfg(target_family = "wasm")]
    browser_access::init(cx);
    plugins::init(plugin_dir, cx);
    desktop::init(cx);
    phone_alerts::init(cx);
    idle::init(cx);
    unwatched::init(cx);
    wake::init(cx);
    keep_awake::init(cx);
    picture_retry::init(cx);
    memory_report::init(cx);
    system_hotkeys::init(system_key, cx);
    push_to_talk::init(cx);
    companion::init(cx);
    agent_voice::init(cx);
    plugin_page::init(cx);
    plugin_calls::init(cx);
    soundboard_player::init(cx);
    soundboard_hotkeys::init(cx);
    soundboard_sync::init(cx);
    settings_sync::init(cx);
    leave_call_on_quit(cx);
    save_places_on_quit(cx);
    #[cfg(feature = "test-control")]
    test_control::init(cx);
    #[cfg(feature = "profiling")]
    profiling::init(cx);
}

/// A key the system reports while Diddy is in the background.
fn system_key(event: global_hotkey::GlobalHotKeyEvent, cx: &mut gpui::App) {
    agent_voice::system_key(&event, cx);
    push_to_talk::system_key(&event, cx);
    soundboard_hotkeys::system_key(&event, cx);
}

/// The app's own shortcuts. GPUI's `secondary-` modifier only parses with an
/// explicit OS, so the platform modifier is spelled out here.
fn key_bindings() -> Vec<gpui::KeyBinding> {
    let (quick_search, find) = if cfg!(target_os = "macos") {
        ("cmd-k", "cmd-f")
    } else {
        ("ctrl-k", "ctrl-f")
    };
    let mut bindings = vec![
        gpui::KeyBinding::new(quick_search, views::ToggleQuickSearch, None),
        gpui::KeyBinding::new(find, views::FindMessages, None),
        gpui::KeyBinding::new("alt-down", views::NextRoom, None),
        gpui::KeyBinding::new("alt-up", views::PreviousRoom, None),
        gpui::KeyBinding::new("alt-shift-down", views::NextUnreadRoom, None),
        gpui::KeyBinding::new("alt-shift-up", views::PreviousUnreadRoom, None),
    ];
    let shortcuts = if cfg!(any(target_os = "macos", target_os = "ios")) {
        "cmd-/"
    } else {
        "ctrl-/"
    };
    bindings.push(gpui::KeyBinding::new(shortcuts, views::OpenShortcuts, None));
    bindings.extend(history_keys());
    bindings.extend(text_size_keys());
    bindings
}

/// The keys that change the size of the text, as in browsers. Every spelling of "larger" counts:
/// some keyboards have "+" without Shift, and not every system drops Shift for a symbol. The
/// first of each is the one the list of shortcuts shows.
#[cfg(not(target_family = "wasm"))]
fn text_size_keys() -> Vec<gpui::KeyBinding> {
    let (larger, smaller, reset) = if cfg!(any(target_os = "macos", target_os = "ios")) {
        (["cmd-+", "cmd-=", "cmd-shift-="], "cmd--", "cmd-0")
    } else {
        (["ctrl-+", "ctrl-=", "ctrl-shift-="], "ctrl--", "ctrl-0")
    };
    let mut bindings: Vec<_> = larger
        .into_iter()
        .map(|keys| gpui::KeyBinding::new(keys, LargerText, None))
        .collect();
    bindings.push(gpui::KeyBinding::new(smaller, SmallerText, None));
    bindings.push(gpui::KeyBinding::new(reset, ResetText, None));
    bindings
}

/// The browser zooms with them.
#[cfg(target_family = "wasm")]
fn text_size_keys() -> Vec<gpui::KeyBinding> {
    Vec::new()
}

/// A key for the size of the text. A phone layout has its own page for it.
fn change_text_size(change: impl FnOnce(u16) -> u16, cx: &mut App) {
    if !state::on_phone(cx) {
        settings::edit(cx, |s| s.font_scale = change(s.font_scale));
    }
}

/// The keys for back and forward.
#[cfg(not(target_family = "wasm"))]
fn history_keys() -> Vec<gpui::KeyBinding> {
    let (back, forward): (&[&str], &[&str]) = if cfg!(target_os = "macos") {
        // In the message field ⌘[ is inline code, so there is a second pair that no field uses.
        // It comes first, as the list of shortcuts shows the first.
        (&["cmd-alt-left", "cmd-["], &["cmd-alt-right", "cmd-]"])
    } else if cfg!(target_os = "ios") {
        (&["cmd-["], &["cmd-]"])
    } else {
        (&["alt-left"], &["alt-right"])
    };
    let back = back
        .iter()
        .map(|&keys| gpui::KeyBinding::new(keys, GoBack, None));
    let forward = forward
        .iter()
        .map(|&keys| gpui::KeyBinding::new(keys, GoForward, None));
    back.chain(forward).collect()
}

/// The browser uses them for its own history.
#[cfg(target_family = "wasm")]
fn history_keys() -> Vec<gpui::KeyBinding> {
    Vec::new()
}

/// The window a shortcut is for.
fn main_window(cx: &App) -> Option<gpui::WindowHandle<views::DiddyRoot>> {
    cx.active_window()
        .or_else(|| cx.windows().first().copied())
        .and_then(|window| window.downcast::<views::DiddyRoot>())
}

/// Closes the settings and whatever else lies over the rooms: a call or a
/// notification opens one.
pub(crate) fn uncover_rooms(cx: &mut App) {
    // The window is busy with the click until it returns.
    cx.defer(|cx| {
        if let Some(window) = main_window(cx) {
            window
                .update(cx, |root, _, cx| root.close_what_covers_rooms(cx))
                .ok();
        }
    });
}

/// Opens another room of the list, unless the settings, a page or a dialog is
/// over it.
fn step_room(step: Step, cx: &mut App) {
    in_rooms(cx, move |_, _, cx| views::step_room(step, cx));
}

/// Back or forward through where the user has been, unless the settings or a
/// dialog are over the rooms.
pub(crate) fn travel(direction: Direction, cx: &mut App) {
    in_rooms(cx, move |root, window, cx| {
        root.travel(direction, window, cx)
    });
}

/// Does what a shortcut for the rooms asks for, unless the settings or a
/// dialog are over them.
fn in_rooms(
    cx: &mut App,
    run: impl FnOnce(&mut views::DiddyRoot, &mut gpui::Window, &mut gpui::Context<views::DiddyRoot>)
    + 'static,
) {
    if let Some(window) = main_window(cx) {
        // The window is busy with this key event until it returns.
        cx.defer(move |cx| {
            let _ = window.update(cx, |root, window, cx| {
                if root.shows_rooms(cx) && !components::focus::in_dialog(window) {
                    run(root, window, cx);
                }
            });
        });
    }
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

/// Writes where the accounts are, if the last move was a moment ago.
fn save_places_on_quit(cx: &mut App) {
    cx.on_app_quit(|cx| {
        let writes = AppState::global(cx).read(cx).flush_last_places();
        async move {
            for write in writes {
                let _ = write.await;
            }
        }
    })
    .detach();
}

/// Whether the main window is opening. It is not among `cx.windows()` until it is there.
#[derive(Default)]
struct WindowOpens(bool);

impl gpui::Global for WindowOpens {}

/// Opens the main window, unless it is already opening: a link or a second start can ask for it
/// before it is there, and must not get another.
pub fn open_main_window(cx: &mut App) {
    if std::mem::replace(&mut cx.default_global::<WindowOpens>().0, true) {
        return;
    }
    let title = desktop::current_window_title(cx);
    let options = WindowOptions {
        window_bounds: Some(window_bounds::initial(cx)),
        window_min_size: Some(window_bounds::min_size()),
        titlebar: Some(views::titlebar::options(title.into())),
        // The title bar's drag row moves the window itself (macOS only).
        app_owns_titlebar_drag: views::titlebar::OVERLAY,
        app_id: Some(APP_ID.into()),
        icon: window_icon(cx),
        // In its power saving mode an iPhone still draws 60 times a second, as fast as many of
        // them ever do; at GPUI's 30 every swipe would stutter.
        #[cfg(target_os = "ios")]
        low_power_frame_interval: Some(std::time::Duration::from_micros(16_667)),
        ..Default::default()
    };
    let window = cx.open_window(options, |window, cx| {
        theme::follow_system_appearance(window);
        window.on_next_frame(|_, cx| startup_stats::first_frame_drawn(cx));
        #[cfg(target_family = "wasm")]
        browser_drop::listen(window.window_handle(), cx);
        cx.new(|cx| {
            window_bounds::remember(window, cx);
            views::DiddyRoot::new(window, cx)
        })
    });
    cx.spawn(async move |cx| {
        let opened = window.await;
        cx.update(|cx| cx.set_global(WindowOpens(false)));
        opened.map(|_| ())
    })
    .detach_and_log_err(cx);
}

/// The window icon of the chosen app icon, which GPUI puts on a window on
/// Linux when it is created (other systems ignore it; the desktop integration
/// in the `diddy` crate changes it afterwards). The installed icon is left alone
/// while the default is chosen.
fn window_icon(cx: &App) -> Option<std::sync::Arc<image::RgbaImage>> {
    let icon = app_icon::current(cx);
    if !cfg!(target_os = "linux") || !app_icon::should_apply(icon, true) {
        return None;
    }
    image::load_from_memory_with_format(icon.png, image::ImageFormat::Png)
        .ok()
        .map(|picture| std::sync::Arc::new(picture.into_rgba8()))
}

/// Tells `apply` whether the theme is dark, now and whenever another one is chosen: for the parts
/// of the screen that the system draws.
pub fn follow_theme(cx: &mut App, apply: impl Fn(bool) + 'static) {
    let apply = std::rc::Rc::new(apply);
    let look = move |cx: &mut App| {
        // A picture over the whole screen is on black in every theme.
        apply(cx.global::<theme::Theme>().dark || cx.global::<OnBlack>().0);
    };
    cx.set_global(OnBlack(false));
    look(cx);
    cx.observe_global::<theme::Theme>(look.clone()).detach();
    cx.observe_global::<OnBlack>(look).detach();
}

/// The screen is black up to its edges, whatever the theme is. Only set where the system draws on
/// it, see [`follow_theme`].
struct OnBlack(bool);

impl gpui::Global for OnBlack {}

pub(crate) fn set_on_black(black: bool, cx: &mut App) {
    if cx
        .try_global::<OnBlack>()
        .is_some_and(|on_black| on_black.0 != black)
    {
        cx.set_global(OnBlack(black));
    }
}

pub fn show_main_window(cx: &mut App) {
    if let Some(window) = cx.windows().first() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    } else {
        open_main_window(cx);
    }
    cx.activate(true);
}

/// Follows the link another program started Diddy with, now or once an account is there for it.
/// Returns whether `args` have one.
pub fn outside_link_launch(args: &[String], cx: &mut App) -> bool {
    let Some(link) = args
        .iter()
        .rev()
        .find_map(|arg| diddy_core::parse_matrix_link(arg))
    else {
        return false;
    };
    AppState::global(cx).update(cx, |state, cx| state.follow_outside_link(link, cx));
    show_main_window(cx);
    true
}

/// Settings the core enforces itself, pushed again after every change and to
/// the core of every account switched to. Only the foreground core checks for
/// app updates.
pub(crate) fn apply_settings_to_core(
    core: &Core,
    settings: &diddy_core::settings::Settings,
    foreground: bool,
) {
    core.set_notifications_enabled(settings.show_notifications);
    core.set_notification_content(settings.notification_content);
    core.set_privacy(
        settings.send_typing_notifications,
        settings.send_read_receipts,
    );
    // An app on iOS cannot replace itself.
    let updates = !cfg!(target_os = "ios");
    core.set_update_checks(updates && foreground && settings.check_updates_at_start);
    core.set_update_channel(settings.update_channel);
    core.set_update_repository(&settings.update_repository);
    core.set_call_voice_settings(settings.voice());
    core.set_call_volumes(settings.call_volumes.gains());
    core.set_call_volume(settings.call_volume);
    core.set_call_share_system_sound(settings.share_system_sound);
    core.set_call_share_smooth(settings.share_smooth);
    core.set_call_verified_devices_only(settings.call_verified_devices_only);
    core.set_message_verified_devices_only(settings.message_verified_devices_only);
}

fn apply_settings_to_audio(settings: &diddy_core::settings::Settings, cx: &App) {
    if let Some(audio) = cx.try_global::<audio::Audio>() {
        audio.player.set_config(audio::config_for(settings));
    }
}

/// Asks the user to have the whole screen recorded, where only the system can start that (iOS), and
/// answers whether there is anything that could record it. Set by the app; without it sharing the
/// screen starts by itself.
pub struct AskForScreen(pub fn() -> bool);
impl gpui::Global for AskForScreen {}

/// What a dialog for files answers: the paths, or `None` when nothing was chosen.
pub type PickedFiles = anyhow::Result<Option<Vec<std::path::PathBuf>>>;

/// Opens the photo library for one or for `several` photos, where photos are not files (iOS). Set
/// by the app.
pub struct PhotoLibrary(
    pub fn(several: bool) -> std::pin::Pin<Box<dyn Future<Output = PickedFiles>>>,
);
impl gpui::Global for PhotoLibrary {}

/// Opens the dialog for files, in the browser client the one of the browser.
/// What was chosen there is read with [`diddy_core::chosen_files`].
pub(crate) fn choose_files(
    cx: &App,
    options: gpui::PathPromptOptions,
) -> impl Future<Output = std::result::Result<PickedFiles, futures_util::future::Aborted>> + use<> {
    #[cfg(target_family = "wasm")]
    {
        let _ = cx;
        let chosen = diddy_core::chosen_files::choose(options.multiple);
        async move { Ok(chosen.await) }
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let chosen = cx.prompt_for_paths(options);
        async move { chosen.await.map_err(|_| futures_util::future::Aborted) }
    }
}

/// Asks where to save a file. The browser client does not ask: the browser puts
/// it with its downloads, or asks itself. Write it with
/// [`diddy_core::chosen_files::write`].
pub(crate) fn choose_place(
    cx: &App,
    name: &str,
) -> impl Future<
    Output = std::result::Result<
        anyhow::Result<Option<std::path::PathBuf>>,
        futures_util::future::Aborted,
    >,
> + use<> {
    #[cfg(target_family = "wasm")]
    {
        let _ = cx;
        std::future::ready(Ok(Ok(Some(name.into()))))
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let place = cx.prompt_for_new_path(&diddy_core::default_download_dir(), Some(name));
        async move { place.await.map_err(|_| futures_util::future::Aborted) }
    }
}

/// Lets the user choose one picture: from the photo library where there is one, else from the
/// files. Answers as GPUI's dialog for files does.
pub(crate) fn choose_picture(
    cx: &App,
) -> impl Future<Output = std::result::Result<PickedFiles, futures_util::future::Aborted>> + use<> {
    choose_pictures(false, cx)
}

/// Like [`choose_picture`], for one picture or for `several`.
pub(crate) fn choose_pictures(
    several: bool,
    cx: &App,
) -> impl Future<Output = std::result::Result<PickedFiles, futures_util::future::Aborted>> + use<> {
    use futures_util::future::Either;
    if let Some(library) = cx.try_global::<PhotoLibrary>() {
        let photo = (library.0)(several);
        Either::Left(async move { Ok(photo.await) })
    } else {
        Either::Right(choose_files(
            cx,
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: several,
                prompt: Some(diddy_i18n::t!("Choose picture").into()),
            },
        ))
    }
}

/// Optional initial value for the editable server field.
pub struct DefaultHomeserver(pub String);
impl gpui::Global for DefaultHomeserver {}

// Browser SDK futures hold JavaScript objects and can only run on this thread.
#[cfg(target_family = "wasm")]
trait SendOutsideWasm {}
#[cfg(target_family = "wasm")]
impl<T> SendOutsideWasm for T {}
#[cfg(not(target_family = "wasm"))]
use std::marker::Send as SendOutsideWasm;

fn spawn_request<T: Send + 'static>(
    cx: &App,
    request: impl Future<Output = T> + SendOutsideWasm + 'static,
) -> gpui::Task<T> {
    #[cfg(target_family = "wasm")]
    {
        cx.spawn(async move |_| request.await)
    }
    #[cfg(not(target_family = "wasm"))]
    {
        cx.background_spawn(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_bindings_parse() {
        // `KeyBinding::new` panics on a keystroke GPUI cannot parse.
        let bindings = key_bindings();
        assert_eq!(
            bindings.len(),
            7 + history_keys().len() + text_size_keys().len()
        );
        for (binding, key) in bindings.iter().zip(["k", "f"]) {
            let keystroke = &binding.keystrokes()[0];
            assert_eq!(keystroke.key(), key);
            let modifiers = keystroke.modifiers();
            if cfg!(target_os = "macos") {
                assert!(modifiers.platform && !modifiers.control);
            } else {
                assert!(modifiers.control && !modifiers.platform);
            }
        }
    }
}
