//! Persisted user preferences as a GPUI global. Every change is saved at once
//! and redraws all windows, so the theme updates without a restart.

use std::path::PathBuf;

use diddy_core::settings::{self as store, Settings};
use gpui::{App, AppContext as _, Context, Entity, Global};

use crate::audio::{Audio, AudioConfig};
use crate::state::GlobalAppState;
use crate::theme;

pub struct GlobalSettings(pub Entity<SettingsStore>);

impl Global for GlobalSettings {}

pub struct SettingsStore {
    settings: Settings,
    path: PathBuf,
}

impl SettingsStore {
    fn new(path: PathBuf) -> Self {
        let settings = store::load(&path).unwrap_or_else(|err| {
            // Keep running with defaults; the next change overwrites the bad file.
            tracing::warn!(error = %err, "ignoring settings file");
            Settings::default()
        });
        Self { settings, path }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    fn change(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let audio_before = self.settings.audio.clone();
        change(&mut self.settings);
        if self.settings.audio != audio_before {
            apply_audio(&self.settings.audio, cx);
        }
        if let Err(err) = store::save(&self.path, &self.settings) {
            tracing::warn!(error = %err, "failed to save settings");
        }
        theme::apply(cx.window_appearance(), &self.settings, cx);
        cx.refresh_windows();
        cx.notify();
    }
}

/// Loads the settings from `path` and makes them the global store.
/// Call before the theme is initialised.
pub fn init(path: PathBuf, cx: &mut App) {
    let store = cx.new(|_| SettingsStore::new(path));
    apply_audio(&store.read(cx).settings.audio, cx);
    cx.set_global(GlobalSettings(store));
}

fn apply_audio(config: &AudioConfig, cx: &App) {
    if let Some(audio) = cx.try_global::<Audio>() {
        audio.player.set_config(config.clone());
        // Configuring drops a ringtone that was just disabled; this restarts
        // one that was just enabled again.
        if let Some(state) = cx.try_global::<GlobalAppState>() {
            state.0.read(cx).sync_ringing(cx);
        }
    }
}

/// A copy of the current settings.
pub fn current(cx: &App) -> Settings {
    cx.global::<GlobalSettings>().0.read(cx).settings.clone()
}

/// Applies `change`, saves and redraws. Call from event handlers.
pub fn edit(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let store = cx.global::<GlobalSettings>().0.clone();
    store.update(cx, |store, cx| store.change(change, cx));
}

/// The store entity, for views that observe it.
pub fn store(cx: &App) -> Entity<SettingsStore> {
    cx.global::<GlobalSettings>().0.clone()
}
