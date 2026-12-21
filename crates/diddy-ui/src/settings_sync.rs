use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use diddy_core::settings::Settings;
use diddy_core::settings_sync::{
    StampFile, Stamps, apply_values, initial_stamps, merge, stamp_changes, synced_values,
};
use diddy_core::{CoreEvent, SessionState, SyncState};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Global, WeakEntity};
use serde_json::Value;

use crate::settings as prefs;
use crate::state::AppState;

/// Changes that come close together, as while dragging a slider, are
/// written once.
const SOON: Duration = Duration::from_millis(1500);

pub struct SettingsSync {
    state: Entity<AppState>,
    /// The account switch it last ran for, once its sync was up.
    ready: Option<u64>,
    /// The settings the stamps were last brought up to date with.
    last_seen: Settings,
    scheduled: bool,
    running: bool,
    /// Something changed during a run: run once more afterwards.
    again: bool,
}

/// Keeps the sync alive for the app's lifetime.
struct GlobalSettingsSync {
    _sync: Entity<SettingsSync>,
}

impl Global for GlobalSettingsSync {}

/// Call after the settings and the app state are set up.
pub fn init(cx: &mut App) {
    let sync = cx.new(SettingsSync::new);
    cx.set_global(GlobalSettingsSync { _sync: sync });
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

fn read_stamps(path: &Path) -> StampFile {
    StampFile::decode(&std::fs::read_to_string(path).unwrap_or_default())
}

fn write_stamps(path: &Path, file: &StampFile) {
    if let Err(error) = diddy_core::private_file::write(path, file.encode()) {
        tracing::warn!("could not save the settings sync stamps: {error:#}");
    }
}

/// The stamps of `user_id`, or those of a first share.
fn stamps_of(file: &StampFile, user_id: &str, settings: &Settings) -> Stamps {
    file.get(user_id).cloned().unwrap_or_else(|| {
        initial_stamps(
            &synced_values(settings),
            &synced_values(&Settings::default()),
        )
    })
}

/// Whether an answer that was fetched for `user_id` is still one to apply.
///
/// The account, the switch and the running sync are checked again after the
/// answer arrives: a user can turn sync off, sign out or go offline while it
/// was in flight.
fn reconcile_still_wanted(
    own_user_id: Option<&str>,
    user_id: &str,
    sync: &SyncState,
    sync_settings: bool,
) -> bool {
    sync_settings && own_user_id == Some(user_id) && matches!(sync, SyncState::Running)
}

impl SettingsSync {
    fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
            if matches!(event, CoreEvent::SyncedSettingsChanged) {
                this.run_soon(cx);
            }
        })
        .detach();
        // Signed in, switched accounts or back online.
        cx.observe(&state, |this, state, cx| {
            let state = state.read(cx);
            let online = matches!(state.session, SessionState::LoggedIn { .. })
                && state.sync == SyncState::Running;
            let ready = online.then(|| state.core_generation());
            if ready != this.ready {
                this.ready = ready;
                if ready.is_some() {
                    this.run_soon(cx);
                }
            }
        })
        .detach();
        let store = prefs::store(cx);
        cx.observe(&store, |this, _, cx| this.settings_changed(cx))
            .detach();
        Self {
            state,
            ready: None,
            last_seen: prefs::current(cx),
            scheduled: false,
            running: false,
            again: false,
        }
    }

    /// Stamps what changed here and shares it soon.
    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let now = prefs::current(cx);
        let previous = std::mem::replace(&mut self.last_seen, now.clone());
        let turned_on = now.sync_settings && !previous.sync_settings;
        let (before, after) = (synced_values(&previous), synced_values(&now));
        let user_id = self.state.read(cx).own_user_id().map(str::to_owned);
        let mut changed = false;
        if let Some(user_id) = user_id
            && before != after
        {
            let path = prefs::sync_file(cx);
            let mut file = read_stamps(&path);
            let at = stamps_of(&file, &user_id, &previous);
            file.set(&user_id, stamp_changes(&before, &after, &at, now_ms()));
            write_stamps(&path, &file);
            changed = true;
        }
        if now.sync_settings && (changed || turned_on) {
            self.run_soon(cx);
        }
    }

    fn run_soon(&mut self, cx: &mut Context<Self>) {
        if self.scheduled {
            return;
        }
        self.scheduled = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SOON).await;
            let _ = this.update(cx, |this, cx| {
                this.scheduled = false;
                this.run(cx);
            });
        })
        .detach();
    }

    /// One run at a time, so two merges never write over each other.
    fn run(&mut self, cx: &mut Context<Self>) {
        if self.running {
            self.again = true;
            return;
        }
        // Offline or off: it runs again once it is ready or turned on.
        if self.ready.is_none() || !prefs::current(cx).sync_settings {
            return;
        }
        self.running = true;
        cx.spawn(async move |this, cx| {
            if let Err(error) = reconcile(&this, cx).await {
                tracing::warn!("could not sync the settings: {error:#}");
            }
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                if std::mem::take(&mut this.again) {
                    this.run_soon(cx);
                }
            });
        })
        .detach();
    }
}

/// Takes over newer settings from the account and writes newer ones there.
async fn reconcile(this: &WeakEntity<SettingsSync>, cx: &mut AsyncApp) -> Result<()> {
    let (core, user_id) = this.update(cx, |this, cx| {
        let state = this.state.read(cx);
        (state.core().clone(), state.own_user_id().map(str::to_owned))
    })?;
    let Some(user_id) = user_id else {
        return Ok(());
    };
    let content = core.pull_synced_settings().await?;
    let content: Value = content
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or(Value::Null);
    let write = this.update(cx, |this, cx| {
        // Switched accounts, went offline, or turned sync off while asking:
        // the next run is for the new state, and this answer is discarded.
        let state = this.state.read(cx);
        if !reconcile_still_wanted(
            state.own_user_id(),
            &user_id,
            &state.sync,
            prefs::current(cx).sync_settings,
        ) {
            return None;
        }
        let path = prefs::sync_file(cx);
        let mut file = read_stamps(&path);
        let local = prefs::current(cx);
        let at = stamps_of(&file, &user_id, &local);
        let merged = merge(&synced_values(&local), &at, &content);
        file.set(&user_id, merged.at);
        write_stamps(&path, &file);
        if !merged.apply.is_empty() {
            let next = apply_values(&local, &merged.apply);
            // Not a change made here: nothing to stamp.
            this.last_seen = next.clone();
            prefs::edit(cx, |settings| *settings = next);
        }
        merged.write
    })?;
    if let Some(write) = write {
        core.push_synced_settings(write.to_string()).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::settings_sync::{StampFile, merge};

    const ACCOUNT: &str = "@alice:example.org";

    #[test]
    fn turning_sync_off_during_a_fetch_discards_the_answer() {
        // The switch is turned off while the account's answer is in flight.
        assert!(!reconcile_still_wanted(
            Some(ACCOUNT),
            ACCOUNT,
            &SyncState::Running,
            false,
        ));
        // Offline and another account also discard the answer.
        assert!(!reconcile_still_wanted(
            Some(ACCOUNT),
            ACCOUNT,
            &SyncState::Offline,
            true,
        ));
        assert!(!reconcile_still_wanted(
            Some("@bob:example.org"),
            ACCOUNT,
            &SyncState::Running,
            true,
        ));
        // Turning sync back on reconciles again with the fresh timestamps.
        assert!(reconcile_still_wanted(
            Some(ACCOUNT),
            ACCOUNT,
            &SyncState::Running,
            true,
        ));
    }

    #[test]
    fn a_discarded_answer_leaves_the_local_stamps_ready_to_reconcile() {
        // Local change made while sync was off: stamped when it was changed.
        let changed_here = serde_json::json!({ "hour24_clock": false })
            .as_object()
            .cloned()
            .expect("shared values");
        let stamp_file = StampFile::decode(r#"{"@alice:example.org":{"hour24_clock":3000}}"#);
        let stamps = stamp_file
            .get(ACCOUNT)
            .expect("the account has stamps")
            .clone();
        // The account went on and changed another key.
        let account_values = serde_json::json!({
            "values": { "date_format": "absolute" },
            "at": { "date_format": 2500 }
        });
        let merged = merge(&changed_here, &stamps, &account_values);
        assert_eq!(merged.apply["date_format"], serde_json::json!("absolute"));
        assert_eq!(merged.at["hour24_clock"], 3000);
        assert_eq!(merged.at["date_format"], 2500);
        let write = merged
            .write
            .expect("the local change is newer than the account");
        assert_eq!(write["values"]["hour24_clock"], serde_json::json!(false));
    }
}
