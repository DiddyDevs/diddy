//! Persisted user preferences as a GPUI global. Every change updates memory and
//! redraws at once. On native targets, disk writes are debounced off the UI
//! thread and flushed synchronously on app quit or backgrounding; in the browser,
//! where a tab can close or reload without a reliable flush hook, changes are
//! saved synchronously to browser storage.

use std::path::{Path, PathBuf};
#[cfg(not(target_family = "wasm"))]
use std::time::Duration;

use diddy_core::settings::{FONT_SCALE_STEP, Settings, clamp_font_scale};
#[cfg(not(target_family = "wasm"))]
use diddy_core::settings_file::{SaveAction, SaveQueue, SaveTicket, WriteGate, WriteOutcome};
use diddy_core::settings_file::{SettingsFile, SettingsProblem};
use gpui::{App, AppContext as _, Context, Entity, Global};
#[cfg(not(target_family = "wasm"))]
use gpui::{AppLifecyclePhase, Task};

use crate::native;
use crate::theme;

/// Settle window before writing edited settings to disk, so slider drags and
/// rapid toggles coalesce into a single off-thread write without blocking the
/// UI thread on `fsync`.
#[cfg(not(target_family = "wasm"))]
const SAVE_DELAY: Duration = Duration::from_millis(250);

pub struct GlobalSettings(pub Entity<SettingsStore>);

impl Global for GlobalSettings {}

pub struct SettingsStore {
    pub(crate) update_source: crate::update_model::UpdateSource,
    pub(crate) preview_consent: std::sync::Arc<()>,
    settings: Settings,
    file: SettingsFile,
    #[cfg(not(target_family = "wasm"))]
    saves: SaveQueue,
    #[cfg(not(target_family = "wasm"))]
    gate: WriteGate,
    /// Cancels the previous debounce wait when a newer edit arrives or a flush
    /// runs.
    #[cfg(not(target_family = "wasm"))]
    debounce_task: Option<Task<()>>,
}

impl SettingsStore {
    fn new(path: PathBuf) -> Self {
        // With the defaults where the file cannot be used; `problem` says so.
        let (file, settings) = SettingsFile::open(path);
        let mut update_source = crate::update_model::UpdateSource::default();
        update_source.select(&settings.update_repository, settings.update_channel);
        // Before the first request.
        diddy_proxy::set(&settings.proxy);
        Self {
            update_source,
            preview_consent: Default::default(),
            settings,
            file,
            #[cfg(not(target_family = "wasm"))]
            saves: SaveQueue::default(),
            #[cfg(not(target_family = "wasm"))]
            gate: WriteGate::new(),
            #[cfg(not(target_family = "wasm"))]
            debounce_task: None,
        }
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
        if before.embeds != self.settings.embeds
            || before.url_preview != self.settings.url_preview
            || before.url_preview_encrypted != self.settings.url_preview_encrypted
        {
            self.preview_consent = Default::default();
            crate::chat_player::stop(cx);
        }
        let scope = redraw_scope(&before, &self.settings);
        // Browser storage is synchronous and a tab can close or reload before
        // any debounce timer fires, so save immediately.
        #[cfg(target_family = "wasm")]
        {
            let before_problem = self.file.problem();
            self.file.save(&self.settings);
            let scope = refresh_on_problem(scope, self.file.problem() != before_problem);
            self.apply_redraw(scope, cx);
        }
        #[cfg(not(target_family = "wasm"))]
        {
            if !self.file.can_save() {
                let before_problem = self.file.problem();
                self.file.record_save(false);
                let scope = refresh_on_problem(scope, self.file.problem() != before_problem);
                self.apply_redraw(scope, cx);
            } else {
                let action = self.saves.mark_dirty();
                self.drive_save(action, cx);
                self.apply_redraw(scope, cx);
            }
        }
    }

    /// Tries to save (or read) again what failed.
    fn retry(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_family = "wasm")]
        {
            // Browser storage is synchronous, so retry writes or rereads
            // immediately instead of waiting for a background task.
            if let Some(stored) = self.file.retry(&self.settings) {
                self.preview_consent = Default::default();
                crate::chat_player::stop(cx);
                self.settings = stored;
            }
            self.apply_redraw(RedrawScope::ReapplyTheme, cx);
        }
        #[cfg(not(target_family = "wasm"))]
        {
            if !self.file.can_save() {
                if let Some(stored) = self.file.retry(&self.settings) {
                    self.preview_consent = Default::default();
                    crate::chat_player::stop(cx);
                    self.settings = stored;
                    self.debounce_task = None;
                    self.saves.reset_persisted();
                }
                self.apply_redraw(RedrawScope::ReapplyTheme, cx);
                return;
            }
            self.debounce_task = None;
            let action = self.saves.request_immediate();
            self.drive_save(action, cx);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn drive_save(&mut self, action: SaveAction, cx: &mut Context<Self>) {
        match action {
            SaveAction::None => {}
            SaveAction::Debounce(token) => {
                // Dropping the previous task cancels its pending timer.
                self.debounce_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SAVE_DELAY).await;
                    let _ = this.update(cx, |store, cx| {
                        if !store.saves.is_current_debounce(token) {
                            return;
                        }
                        store.debounce_task = None;
                        let action = store.saves.timer_fired(token);
                        store.drive_save(action, cx);
                    });
                }));
            }
            SaveAction::Write(ticket) => {
                self.debounce_task = None;
                self.spawn_write(ticket, cx);
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn spawn_write(&self, ticket: SaveTicket, cx: &mut Context<Self>) {
        let path = self.file.path().to_path_buf();
        let settings = self.settings.clone();
        let gate = self.gate.clone();
        let write = cx.background_spawn(async move { gate.write(&path, &settings, ticket) });
        cx.spawn(async move |this, cx| {
            let outcome = write.await;
            let _ = this.update(cx, |store, cx| {
                store.on_write_finished(ticket, outcome, cx);
            });
        })
        .detach();
    }

    #[cfg(not(target_family = "wasm"))]
    fn on_write_finished(
        &mut self,
        ticket: SaveTicket,
        outcome: WriteOutcome,
        cx: &mut Context<Self>,
    ) {
        let before_problem = self.file.problem();
        let (applied, next) = self.saves.write_finished(ticket, outcome);
        if let Some(written) = applied {
            self.file.record_save(written);
        }
        if self.file.problem() != before_problem {
            cx.refresh_windows();
            cx.notify();
        }
        self.drive_save(next, cx);
    }

    /// Persists any pending edits synchronously before the process exits or is
    /// suspended. Serializes with any in-flight background write so an older
    /// snapshot can never overwrite the flushed state.
    #[cfg(not(target_family = "wasm"))]
    fn flush_sync(&mut self) {
        self.debounce_task = None;
        if !self.file.can_save() {
            return;
        }
        let Some(ticket) = self.saves.prepare_flush() else {
            return;
        };
        let outcome = self.gate.flush(self.file.path(), &self.settings, ticket);
        if let Some(written) = self.saves.finish_flush(ticket, outcome) {
            self.file.record_save(written);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn flush_on_background(&mut self, cx: &mut Context<Self>) {
        let before_problem = self.file.problem();
        self.flush_sync();
        if self.file.problem() != before_problem {
            cx.refresh_windows();
            cx.notify();
        }
    }

    fn apply_redraw(&mut self, scope: RedrawScope, cx: &mut Context<Self>) {
        // Record every edit and reload before observers can coalesce notifications.
        self.update_source.select(
            &self.settings.update_repository,
            self.settings.update_channel,
        );
        diddy_proxy::set(&self.settings.proxy);
        // Refreshes the windows itself when it changed.
        let less = less_motion(&self.settings, cx);
        cx.set_reduce_motion(less);
        match scope {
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
        || before.blur_behind_window != after.blur_behind_window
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
        || before.embeds != after.embeds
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
    if theme_changed(before, after) {
        RedrawScope::ReapplyTheme
    } else if global_visual_changed(before, after) {
        RedrawScope::RefreshWindows
    } else {
        RedrawScope::NotifyOnly
    }
}

/// Makes a save problem change refresh the windows, which show the notice.
fn refresh_on_problem(scope: RedrawScope, problem_changed: bool) -> RedrawScope {
    if problem_changed && scope == RedrawScope::NotifyOnly {
        RedrawScope::RefreshWindows
    } else {
        scope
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
    // Native targets flush any debounced edits before exit so closing right
    // after changing a setting never loses it. The browser saves each change
    // synchronously in `change` instead.
    #[cfg(not(target_family = "wasm"))]
    {
        cx.on_app_quit(|cx| {
            if let Some(store) = cx.try_global::<GlobalSettings>().map(|g| g.0.clone()) {
                store.update(cx, |store, _| store.flush_sync());
            }
            async {}
        })
        .detach();
        // On iOS the system may suspend and terminate the app in the background
        // without calling `on_app_quit`, so flush pending edits when leaving the
        // foreground too.
        cx.on_app_lifecycle(|phase, cx| {
            if matches!(
                phase,
                AppLifecyclePhase::Background | AppLifecyclePhase::Disconnected
            ) && let Some(store) = cx.try_global::<GlobalSettings>().map(|g| g.0.clone())
            {
                store.update(cx, |store, cx| store.flush_on_background(cx));
            }
        })
        .detach();
    }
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

/// The next text size up or down on the steps of [`FONT_SCALE_STEP`].
pub fn step_font_scale(current: u16, up: bool) -> u16 {
    let (current, step) = (i32::from(current), i32::from(FONT_SCALE_STEP));
    let next = if up {
        (current / step + 1) * step
    } else {
        ((current + step - 1) / step - 1) * step
    };
    clamp_font_scale(next)
}

/// Applies `change`, redraws immediately and saves it. Native targets debounce
/// the off-thread write; the browser saves synchronously to browser storage.
/// Call from event handlers.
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
    use diddy_core::settings::{FONT_SCALE_MAX, FONT_SCALE_MIN};

    use super::*;

    #[test]
    fn the_text_size_steps_between_its_limits() {
        assert_eq!(step_font_scale(100, true), 105);
        assert_eq!(step_font_scale(100, false), 95);
        // A value typed earlier goes to the next step, not past it.
        assert_eq!(step_font_scale(112, true), 115);
        assert_eq!(step_font_scale(112, false), 110);
        assert_eq!(step_font_scale(FONT_SCALE_MAX, true), FONT_SCALE_MAX);
        assert_eq!(step_font_scale(FONT_SCALE_MIN, false), FONT_SCALE_MIN);
    }

    #[test]
    fn redraw_scope_distinguishes_local_visual_and_theme_changes() {
        let base = Settings::default();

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

        let mut blur = base.clone();
        blur.blur_behind_window = true;
        assert_eq!(redraw_scope(&base, &blur), RedrawScope::ReapplyTheme);
    }

    #[test]
    fn a_problem_change_refreshes_the_windows() {
        assert_eq!(
            refresh_on_problem(RedrawScope::NotifyOnly, true),
            RedrawScope::RefreshWindows
        );
        assert_eq!(
            refresh_on_problem(RedrawScope::NotifyOnly, false),
            RedrawScope::NotifyOnly
        );
        assert_eq!(
            refresh_on_problem(RedrawScope::ReapplyTheme, true),
            RedrawScope::ReapplyTheme
        );
    }
}
