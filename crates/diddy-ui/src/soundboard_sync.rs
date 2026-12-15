//! Keeps the MyInstants sounds of the soundboard the same on all devices, as
//! the previous client's `useSoundboardSync` does: downloads sounds added
//! elsewhere, deletes sounds removed elsewhere and writes this device's own
//! changes. The rules are in [`diddy_core::soundboard_sync`].
//!
//! It runs shortly after signing in or switching accounts, when the account's
//! list changes and after an import or a deletion here.
//!
//! Downloading is the only part that contacts MyInstants. It happens by
//! itself only with "Download synced sounds automatically" on (off by
//! default); otherwise the list still syncs, the sounds this device lacks are
//! reported by [`missing`] and [`download`] fetches them when the user asks.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use diddy_audio::{Clip, ClipId, Soundboard, prepare_download};
use diddy_core::myinstants::sound_extension;
use diddy_core::soundboard_sync::{
    LocalSound, SoundList, SyncFile, SyncedSound, downloads_wanted, syncs_with,
};
use diddy_core::{CoreEvent, SessionState, SyncState};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Global, WeakEntity};

use crate::audio::{self, Audio};
use crate::state::AppState;

const FILE_NAME: &str = "sync.json";
/// Changes that come close together, as during an import, are written once.
const SOON: Duration = Duration::from_secs(2);
/// Pause between two downloads, to be gentle with MyInstants.
const DOWNLOAD_PAUSE: Duration = Duration::from_millis(300);

pub struct SoundboardSync {
    state: Entity<AppState>,
    /// The account switch it last ran for, once its sync was up.
    ready: Option<u64>,
    scheduled: bool,
    running: bool,
    /// Something changed during a run: run once more afterwards.
    again: bool,
    /// Sounds that could not be downloaded (gone from MyInstants, say): not
    /// tried again until the next start.
    failed: HashSet<String>,
    /// Sounds of the account this device does not have.
    missing: Vec<SyncedSound>,
    /// Paths the user asked to download.
    requested: Vec<String>,
    /// Paths being downloaded at the moment.
    downloading: HashSet<String>,
    /// Why the last download the user asked for failed.
    error: Option<String>,
}

struct GlobalSoundboardSync(Entity<SoundboardSync>);

impl Global for GlobalSoundboardSync {}

pub fn init(cx: &mut App) {
    let sync = cx.new(SoundboardSync::new);
    cx.set_global(GlobalSoundboardSync(sync));
}

/// The sounds of the account this device does not have (yet), newest first.
pub fn missing(cx: &App) -> Vec<SyncedSound> {
    cx.try_global::<GlobalSoundboardSync>()
        .map(|sync| sync.0.read(cx).missing.clone())
        .unwrap_or_default()
}

/// Whether the sound at `path` is being downloaded now.
pub fn is_downloading(path: &str, cx: &App) -> bool {
    cx.try_global::<GlobalSoundboardSync>()
        .is_some_and(|sync| sync.0.read(cx).downloading.contains(path))
}

/// Why the last download the user asked for failed.
pub fn download_error(cx: &App) -> Option<String> {
    cx.try_global::<GlobalSoundboardSync>()
        .and_then(|sync| sync.0.read(cx).error.clone())
}

/// The user asks to download these sounds (MyInstants paths), also with the
/// automatic download off.
pub fn download(paths: Vec<String>, cx: &mut App) {
    let Some(sync) = cx.try_global::<GlobalSoundboardSync>() else {
        return;
    };
    sync.0.clone().update(cx, |sync, cx| {
        sync.error = None;
        for path in paths {
            // A sound that failed before is tried again on request.
            sync.failed.remove(&path);
            if !sync.requested.contains(&path) {
                sync.requested.push(path);
            }
        }
        sync.run(cx);
        cx.notify();
    });
    audio::library_changed(cx);
}

/// The automatic download was turned on or off: look again soon.
pub fn auto_download_changed(cx: &mut App) {
    if let Some(sync) = cx.try_global::<GlobalSoundboardSync>() {
        sync.0.clone().update(cx, |sync, cx| sync.run_soon(cx));
    }
}

/// The user imported a sound here.
pub fn sound_added(path: &str, name: &str, cx: &mut App) {
    note(|pending, now| pending.add(path, name, now), cx);
}

/// The user deleted a sound here.
pub fn sound_removed(path: &str, cx: &mut App) {
    note(|pending, now| pending.remove(path, now), cx);
}

/// Remembers a change until the account has it, and syncs soon.
fn note(change: impl FnOnce(&mut SoundList, u64), cx: &mut App) {
    let Some(library) = cx.try_global::<Audio>().map(|a| a.soundboard.clone()) else {
        return;
    };
    let now = now_ms();
    let mut file = read_file(&library);
    change(&mut file.pending, now);
    if let Err(error) = write_file(&library, &file) {
        tracing::warn!("could not remember a soundboard change: {error:#}");
    }
    if let Some(sync) = cx.try_global::<GlobalSoundboardSync>() {
        sync.0.clone().update(cx, |sync, cx| sync.run_soon(cx));
    }
}

fn file_path(library: &Soundboard) -> PathBuf {
    library.directory().join(FILE_NAME)
}

fn read_file(library: &Soundboard) -> SyncFile {
    let json = std::fs::read_to_string(file_path(library)).unwrap_or_default();
    SyncFile::decode(&json, now_ms())
}

fn write_file(library: &Soundboard, file: &SyncFile) -> Result<()> {
    diddy_core::private_file::write(&file_path(library), file.encode())
        .context("write the soundboard sync file")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

impl SoundboardSync {
    fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
            if matches!(event, CoreEvent::SoundboardChanged) {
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
        Self {
            state,
            ready: None,
            scheduled: false,
            running: false,
            again: false,
            failed: HashSet::new(),
            missing: Vec::new(),
            requested: Vec::new(),
            downloading: HashSet::new(),
            error: None,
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

    /// One run at a time, so a sound is never downloaded twice.
    fn run(&mut self, cx: &mut Context<Self>) {
        if self.running {
            self.again = true;
            return;
        }
        // Offline: the next time it is ready it runs again.
        if self.ready.is_none() {
            return;
        }
        self.running = true;
        cx.spawn(async move |this, cx| {
            if let Err(error) = reconcile(&this, cx).await {
                tracing::warn!("could not sync the soundboard: {error:#}");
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

async fn clips(library: &Soundboard, cx: &mut AsyncApp) -> Result<Vec<Clip>> {
    let library = library.clone();
    cx.background_spawn(async move { library.list() }).await
}

/// Brings the account's list and this device's library in step.
async fn reconcile(this: &WeakEntity<SoundboardSync>, cx: &mut AsyncApp) -> Result<()> {
    let (core, me, generation, library) = this.update(cx, |this, cx| {
        let state = this.state.read(cx);
        let me = match &state.session {
            SessionState::LoggedIn { user_id, .. } => Some(user_id.clone()),
            _ => None,
        };
        let library = cx.global::<Audio>().soundboard.clone();
        (state.core().clone(), me, state.core_generation(), library)
    })?;
    let Some(me) = me else {
        forget_missing(this, cx)?;
        return Ok(());
    };
    let signed_in: Vec<String> = core
        .connection_profiles()
        .await?
        .into_iter()
        .filter(|profile| profile.signed_in)
        .filter_map(|profile| profile.user_id)
        .collect();
    let mut file = read_file(&library);
    if !syncs_with(file.owner.as_deref(), &me, &signed_in) {
        forget_missing(this, cx)?;
        return Ok(());
    }
    if file.owner.as_deref() != Some(&me) {
        file.owner = Some(me);
        write_file(&library, &file)?;
    }
    let local: Vec<(String, String)> = clips(&library, cx)
        .await?
        .into_iter()
        .filter_map(|clip| Some((clip.myinstants?, clip.name)))
        .collect();
    let sent = file.pending;
    let account = core.sync_soundboard(sent.clone(), local).await?;

    // Changes made while that was on its way stay pending, and count already.
    let mut file = read_file(&library);
    file.pending = file.pending.without(&sent);
    write_file(&library, &file)?;
    let list = account.with_changes(&file.pending, now_ms());

    // Read again: the library may have changed meanwhile.
    let clips: Vec<LocalSound<ClipId>> = clips(&library, cx)
        .await?
        .into_iter()
        .map(|clip| LocalSound {
            id: clip.id,
            name: clip.name,
            path: clip.myinstants,
        })
        .collect();
    let plan = list.plan(&clips);
    if !plan.link.is_empty() || !plan.remove.is_empty() {
        let writer = library.clone();
        cx.background_spawn(async move {
            for (id, path) in plan.link {
                if let Err(error) = writer.set_source(id, &path) {
                    tracing::warn!("could not link a synced sound: {error:#}");
                }
            }
            for id in plan.remove {
                if let Err(error) = writer.delete(id) {
                    tracing::warn!("could not delete a sound removed elsewhere: {error:#}");
                }
            }
        })
        .await;
        cx.update(audio::library_changed);
    }

    // The list syncs either way; downloading is for the user to allow.
    let automatic = cx.update(|cx| crate::settings::current(cx).soundboard_auto_download);
    let requested = this.update(cx, |this, cx| {
        // Not for an account that has been left meanwhile.
        if this.state.read(cx).core_generation() != generation {
            return Vec::new();
        }
        this.missing = plan.download.clone();
        cx.notify();
        std::mem::take(&mut this.requested)
    })?;
    cx.update(audio::library_changed);
    for sound in downloads_wanted(&plan.download, automatic, &requested) {
        let asked = requested.contains(&sound.path);
        let wanted = this.update(cx, |this, cx| {
            // Another account is on screen now.
            let same_account = this.state.read(cx).core_generation() == generation;
            let skip = !asked && this.failed.contains(&sound.path);
            if same_account && !skip {
                this.downloading.insert(sound.path.clone());
                cx.notify();
            }
            same_account.then_some(!skip)
        })?;
        match wanted {
            None => break,
            Some(false) => continue,
            Some(true) => {}
        }
        // Deleted here while the others were downloading.
        if read_file(&library).pending.is_removed(&sound.path) {
            this.update(cx, |this, cx| {
                this.downloading.remove(&sound.path);
                cx.notify();
            })?;
            continue;
        }
        let added = match core.myinstants_download(sound.path.clone()).await {
            Ok(bytes) => {
                let writer = library.clone();
                let (path, name) = (sound.path.clone(), sound.name.clone());
                cx.background_spawn(async move {
                    let clip = prepare_download(bytes, &sound_extension(&path))?;
                    writer.add_download(&name, &path, clip)
                })
                .await
            }
            Err(error) => Err(error),
        };
        let done = added.is_ok();
        if let Err(error) = &added {
            tracing::warn!(path = %sound.path, "could not download a synced sound: {error:#}");
        }
        this.update(cx, |this, cx| {
            this.downloading.remove(&sound.path);
            match added {
                Ok(_) => this.missing.retain(|missing| missing.path != sound.path),
                Err(error) => {
                    if asked {
                        this.error =
                            Some(format!("Could not download “{}”: {error:#}", sound.name));
                    }
                    this.failed.insert(sound.path);
                }
            }
            cx.notify();
        })?;
        if done {
            cx.update(audio::library_changed);
        }
        cx.background_executor().timer(DOWNLOAD_PAUSE).await;
    }
    cx.update(audio::library_changed);
    Ok(())
}

/// No account is synced with: nothing is missing.
fn forget_missing(this: &WeakEntity<SoundboardSync>, cx: &mut AsyncApp) -> Result<()> {
    this.update(cx, |this, cx| {
        this.missing.clear();
        this.requested.clear();
        cx.notify();
    })?;
    cx.update(audio::library_changed);
    Ok(())
}
