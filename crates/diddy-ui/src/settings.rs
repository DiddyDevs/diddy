//! Persisted user preferences as a GPUI global. Every change is saved at once
//! and redraws all windows, so the theme updates without a restart.

use std::path::{Path, PathBuf};

use diddy_core::settings::Settings;
use diddy_core::settings_file::{SettingsFile, SettingsProblem};
use gpui::{App, AppContext as _, Context, Entity, Global};

use crate::native;
use crate::theme;

pub struct GlobalSettings(pub Entity<SettingsStore>);

impl Global for GlobalSettings {}

pub struct SettingsStore {
    settings: Settings,
    file: SettingsFile,
}

impl SettingsStore {
    fn new(path: PathBuf) -> Self {
        // With the defaults where the file cannot be used; `problem` says so.
        let (file, settings) = SettingsFile::open(path);
        Self { settings, file }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    fn change(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings == before {
            return;
        }
        self.file.save(&self.settings);
        self.apply_redraw(redraw_scope(&before, &self.settings), cx);
    }

    /// Tries to save (or read) again what failed.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(stored) = self.file.retry(&self.settings) {
            self.settings = stored;
        }
        self.apply_redraw(RedrawScope::ReapplyTheme, cx);
    }

    fn apply_redraw(&self, scope: RedrawScope, cx: &mut Context<Self>) {
        // Refreshes the windows itself when it changed.
        let less = less_motion(&self.settings, cx);
        cx.set_reduce_motion(less);
        match scope {
            RedrawScope::None => {}
            RedrawScope::NotifyOnly => cx.notify(),
            RedrawScope::RefreshWindows => {
                cx.refresh_windows();
                cx.notify();
            }
            RedrawScope::ReapplyTheme => {
                theme::apply(cx.window_appearance(), &self.settings, cx);
                cx.refresh_windows();
                cx.notify();
            }
        }
    }
}

/// How widely a settings change must redraw:
/// - `ReapplyTheme`: palette/background/opacity changed; rebuild `Theme` and refresh windows.
/// - `RefreshWindows`: visual preference read without observing `SettingsStore` changed.
/// - `NotifyOnly`: only observers of `SettingsStore` (sidebar, timeline, member panel, etc.)
///   or non-visual preferences changed — skip refreshing every window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RedrawScope {
    None,
    NotifyOnly,
    RefreshWindows,
    ReapplyTheme,
}

fn theme_changed(before: &Settings, after: &Settings) -> bool {
    before.theme_mode != after.theme_mode
        || before.theme != after.theme
        || before.light_theme != after.light_theme
        || before.dark_theme != after.dark_theme
        || before.accent != after.accent
        || before.own_accent != after.own_accent
        || before.monochrome_mode != after.monochrome_mode
        || before.custom_accent != after.custom_accent
        || before.custom_background != after.custom_background
        || before.custom_text != after.custom_text
        || before.gradient_background != after.gradient_background
        || before.gradient_from != after.gradient_from
        || before.gradient_to != after.gradient_to
        || before.gradient_angle != after.gradient_angle
        || before.background_file != after.background_file
        || before.panel_opacity != after.panel_opacity
}

/// Settings that redraw views across the app without observing `SettingsStore`.
fn global_visual_changed(before: &Settings, after: &Settings) -> bool {
    before.font_scale != after.font_scale
        || before.language != after.language
        || before.background_video_sound != after.background_video_sound
        || before.background_volume != after.background_volume
        || before.dynamic_page_title != after.dynamic_page_title
        || before.direct_messages_in_spaces != after.direct_messages_in_spaces
        || before.show_startup_stats != after.show_startup_stats
        || before.animated_avatars != after.animated_avatars
        || before.avatars_only_while_speaking != after.avatars_only_while_speaking
        || before.show_nameplates != after.show_nameplates
        || before.show_profile_effects != after.show_profile_effects
        || before.show_profile_frames != after.show_profile_frames
        || before.legacy_username_color != after.legacy_username_color
        || before.media_auto_load != after.media_auto_load
        || before.url_preview != after.url_preview
        || before.url_preview_encrypted != after.url_preview_encrypted
        || before.spell_check != after.spell_check
        || before.hour24_clock != after.hour24_clock
        || before.date_format != after.date_format
        || before.developer_tools != after.developer_tools
        || before.agent_voice_show_others != after.agent_voice_show_others
        || before.share_system_sound != after.share_system_sound
        || before.share_smooth != after.share_smooth
}

fn redraw_scope(before: &Settings, after: &Settings) -> RedrawScope {
    if before == after {
        RedrawScope::None
    } else if theme_changed(before, after) {
        RedrawScope::ReapplyTheme
    } else if global_visual_changed(before, after) {
        RedrawScope::RefreshWindows
    } else {
        RedrawScope::NotifyOnly
    }
}

/// The folder with the settings and what belongs to them.
struct DataFolder(PathBuf);

impl Global for DataFolder {}

pub fn data_folder(cx: &App) -> PathBuf {
    cx.try_global::<DataFolder>()
        .map(|folder| folder.0.clone())
        .unwrap_or_default()
}

/// Loads the settings from `path` and makes them the global store.
/// Call before the theme is initialised.
pub fn init(path: PathBuf, cx: &mut App) {
    let folder = path.parent().map(Path::to_path_buf);
    cx.set_global(DataFolder(folder.unwrap_or_default()));
    let store = cx.new(|_| SettingsStore::new(path));
    cx.set_global(GlobalSettings(store));
    follow_system(cx);
}

fn less_motion(settings: &Settings, cx: &App) -> bool {
    settings.reduce_motion || native::native(cx).is_some_and(|native| (native.reduce_motion)())
}

/// Asks the system of a phone again what one can change there while Diddy runs.
pub fn follow_system(cx: &mut App) {
    let less = less_motion(get(cx), cx);
    cx.set_reduce_motion(less);
    crate::timeline_model::set_24_hour_clock(hour24(cx));
}

#[cfg(feature = "test-control")]
thread_local! {
    /// Tests pretend that a phone is short of power.
    pub(crate) static SHORT_OF_POWER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether pictures and decorations of other people stand still to save power: in the power
/// saving mode of a phone or tablet. A computer has the setting for less motion.
pub fn saves_power(cx: &App) -> bool {
    #[cfg(feature = "test-control")]
    if SHORT_OF_POWER.get() {
        return true;
    }
    cfg!(target_os = "ios") && cx.power_mode() == gpui::PowerMode::LowPower
}

/// Whether times read 16:00 rather than 4:00 PM. A phone has a setting for all its apps.
pub fn hour24(cx: &App) -> bool {
    native::native(cx).map_or_else(|| get(cx).hour24_clock, |native| (native.hour24)())
}

/// The current settings. Views read them in every frame, so not a copy.
pub fn get(cx: &App) -> &Settings {
    cx.global::<GlobalSettings>().0.read(cx).settings()
}

/// A copy of the current settings, to keep.
pub fn current(cx: &App) -> Settings {
    cx.global::<GlobalSettings>().0.read(cx).settings.clone()
}

/// Whether the composer's text is read as Markdown when sent.
pub fn markdown(cx: &App) -> bool {
    get(cx).markdown_formatting
}

/// Applies `change`, saves and redraws. Call from event handlers.
pub fn edit(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let store = cx.global::<GlobalSettings>().0.clone();
    store.update(cx, |store, cx| store.change(change, cx));
}

/// What the user has to be told about the settings file.
pub fn problem(cx: &App) -> Option<SettingsProblem> {
    cx.global::<GlobalSettings>().0.read(cx).file.problem()
}

pub fn retry(cx: &mut App) {
    let store = cx.global::<GlobalSettings>().0.clone();
    store.update(cx, |store, cx| store.retry(cx));
}

pub fn dismiss_problem(cx: &mut App) {
    let store = cx.global::<GlobalSettings>().0.clone();
    store.update(cx, |store, _| store.file.dismiss());
    cx.refresh_windows();
}

/// Shows the language the settings name, for instance after a language file
/// was loaded or removed, and redraws.
pub fn apply_language(cx: &mut App) {
    let before = diddy_i18n::active_language();
    let after = diddy_i18n::select(&get(cx).language);
    cx.refresh_windows();
    if before != after {
        crate::plugin_calls::language_changed(cx);
    }
}

/// Where this device remembers when it changed the shared settings, next to
/// the settings file.
pub fn sync_file(cx: &App) -> PathBuf {
    cx.global::<GlobalSettings>()
        .0
        .read(cx)
        .file
        .path()
        .with_file_name(diddy_core::settings_sync::StampFile::FILE_NAME)
}

/// The store entity, for views that observe it.
pub fn store(cx: &App) -> Entity<SettingsStore> {
    cx.global::<GlobalSettings>().0.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redraw_scope_distinguishes_local_visual_and_theme_changes() {
        let base = Settings::default();
        assert_eq!(redraw_scope(&base, &base), RedrawScope::None);

        let mut folded = base.clone();
        folded
            .folded_categories
            .insert("home".into(), vec!["rooms".into()]);
        assert_eq!(redraw_scope(&base, &folded), RedrawScope::NotifyOnly);

        let mut markdown = base.clone();
        markdown.markdown_formatting = !base.markdown_formatting;
        assert_eq!(redraw_scope(&base, &markdown), RedrawScope::NotifyOnly);

        let mut zoom = base.clone();
        zoom.font_scale = 115;
        assert_eq!(redraw_scope(&base, &zoom), RedrawScope::RefreshWindows);

        let mut accent = base.clone();
        accent.accent = diddy_core::settings::Accent::Blue;
        assert_eq!(redraw_scope(&base, &accent), RedrawScope::ReapplyTheme);
    }
}
