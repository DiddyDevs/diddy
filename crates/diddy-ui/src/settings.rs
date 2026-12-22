//! Persisted user preferences as a GPUI global. Every change is saved at once
//! and redraws all windows, so the theme updates without a restart.

use std::path::PathBuf;

use diddy_core::settings::Settings;
use diddy_core::settings_file::{SettingsFile, SettingsProblem};
use gpui::{App, AppContext as _, Context, Entity, Global};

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
        change(&mut self.settings);
        self.file.save(&self.settings);
        self.redraw(cx);
    }

    /// Tries to save (or read) again what failed.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(stored) = self.file.retry(&self.settings) {
            self.settings = stored;
        }
        self.redraw(cx);
    }

    fn redraw(&self, cx: &mut Context<Self>) {
        theme::apply(cx.window_appearance(), &self.settings, cx);
        cx.refresh_windows();
        cx.notify();
    }
}

/// Loads the settings from `path` and makes them the global store.
/// Call before the theme is initialised.
pub fn init(path: PathBuf, cx: &mut App) {
    let store = cx.new(|_| SettingsStore::new(path));
    cx.set_global(GlobalSettings(store));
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
    diddy_i18n::select(&get(cx).language);
    cx.refresh_windows();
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
