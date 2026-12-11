//! Keeps the MyInstants sounds of the soundboard the same on all devices, as
//! the previous client's `useSoundboardSync` does: downloads sounds added
//! elsewhere, deletes sounds removed elsewhere and writes this device's own
//! changes. The rules are in [`diddy_core::soundboard_sync`].
//!
//! It runs shortly after signing in or switching accounts, when the account's
//! list changes and after an import or a deletion here.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use diddy_audio::{Clip, ClipId, Soundboard, prepare_download};
use diddy_core::myinstants::sound_extension;
use diddy_core::soundboard_sync::{LocalSound, SoundList, SyncFile, syncs_with};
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
}

struct GlobalSoundboardSync(Entity<SoundboardSync>);

impl Global for GlobalSoundboardSync {}

pub fn init(cx: &mut App) {
    let sync = cx.new(SoundboardSync::new);
    cx.set_global(GlobalSoundboardSync(sync));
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
    std::fs::create_dir_all(library.directory())?;
    std::fs::write(file_path(library), file.encode()).context("write the soundboard sync file")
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

    for sound in plan.download {
        let wanted = this.update(cx, |this, cx| {
            // Another account is on screen now.
            let same_account = this.state.read(cx).core_generation() == generation;
            same_account.then(|| !this.failed.contains(&sound.path))
        })?;
        match wanted {
            None => break,
            Some(false) => continue,
            Some(true) => {}
        }
        // Deleted here while the others were downloading.
        if read_file(&library).pending.is_removed(&sound.path) {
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
        match added {
            Ok(_) => cx.update(audio::library_changed),
            Err(error) => {
                tracing::warn!(path = %sound.path, "could not download a synced sound: {error:#}");
                this.update(cx, |this, _| this.failed.insert(sound.path))?;
            }
        }
        cx.background_executor().timer(DOWNLOAD_PAUSE).await;
    }
    Ok(())
}
