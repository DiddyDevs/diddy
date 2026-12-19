//! Runs installed plugins and routes events to them.
//!
//! The manager is the only thing the application talks to. It is cheap to
//! clone and thread-safe, and its calls block while plugin code runs (bounded
//! by the sandbox limits), so the application calls them from a background
//! task, never from the UI thread. [`PluginManager::summaries`],
//! [`PluginManager::commands`] and [`PluginManager::has_command`] never wait
//! for a running plugin.
//!
//! Locks are taken in the order `instance`, then `store_lock`. `info` and the
//! entry map are only held briefly and never while waiting for either of those.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};

use crate::api::{CommandInvocation, CommandReply, CommandSpec, Effect, MessageEvent};
use crate::host::{HostConfig, RateLimiter};
use crate::manifest::Permission;
use crate::runtime::{Limits, LoadedPlugin, Runtime};
use crate::store::{Candidate, InstalledPlugin, MAX_WASM_BYTES, PluginStore};

/// After this many failed calls in a row a plugin is switched off until the
/// user enables it again, so a broken plugin cannot crash on every message.
pub const MAX_CONSECUTIVE_FAULTS: u32 = 3;

const SEND_BURST: usize = 10;
const SEND_WINDOW: Duration = Duration::from_secs(10);
const NOTIFY_BURST: usize = 5;
const NOTIFY_WINDOW: Duration = Duration::from_secs(10);
const MAX_EFFECTS_PER_CALL: usize = 8;

/// Something a plugin asked for, with who asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub plugin_id: String,
    pub plugin_name: String,
    pub effect: Effect,
}

/// What running a slash command amounts to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    /// No enabled plugin handles this command; treat the text as a message.
    Unknown,
    /// Send `body` to the room instead of the typed text.
    Send { body: String, actions: Vec<Action> },
    /// Nothing to send.
    Handled { actions: Vec<Action> },
    /// Show `message` to the user and keep what they typed.
    Failed {
        message: String,
        actions: Vec<Action>,
    },
}

/// A command as listed to the user, e.g. in a hint above the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredCommand {
    pub plugin_id: String,
    pub plugin_name: String,
    pub spec: CommandSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginStatus {
    Disabled,
    /// Enabled and working, or waiting for its first event.
    Enabled,
    /// The last call failed. `disabled` tells whether that switched it off.
    Crashed {
        reason: String,
        disabled: bool,
    },
}

/// A plugin as the settings view shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// What the plugin may do: what it asked for and the user granted.
    pub permissions: Vec<Permission>,
    pub enabled: bool,
    pub status: PluginStatus,
    pub commands: Vec<CommandSpec>,
}

struct EntryInfo {
    plugin: InstalledPlugin,
    commands: Vec<CommandSpec>,
    consecutive_faults: u32,
    last_fault: Option<String>,
}

impl EntryInfo {
    /// Forgets everything learnt from running the plugin.
    fn reset(&mut self) {
        self.commands.clear();
        self.consecutive_faults = 0;
        self.last_fault = None;
    }
}

struct Entry {
    info: Mutex<EntryInfo>,
    /// Held for the duration of a call; `None` until loaded and after a crash.
    instance: Mutex<Option<LoadedPlugin>>,
    send_limit: Arc<Mutex<RateLimiter>>,
    notify_limit: Arc<Mutex<RateLimiter>>,
}

impl Entry {
    fn new(plugin: InstalledPlugin) -> Self {
        Self {
            info: Mutex::new(EntryInfo {
                plugin,
                commands: Vec::new(),
                consecutive_faults: 0,
                last_fault: None,
            }),
            instance: Mutex::new(None),
            send_limit: Arc::new(Mutex::new(RateLimiter::new(SEND_BURST, SEND_WINDOW))),
            notify_limit: Arc::new(Mutex::new(RateLimiter::new(NOTIFY_BURST, NOTIFY_WINDOW))),
        }
    }

    fn info(&self) -> MutexGuard<'_, EntryInfo> {
        lock(&self.info)
    }

    fn summary(&self) -> PluginSummary {
        let info = self.info();
        let manifest = &info.plugin.manifest;
        let enabled = info.plugin.state.enabled;
        let status = match (&info.last_fault, enabled) {
            (Some(reason), _) => PluginStatus::Crashed {
                reason: reason.clone(),
                disabled: !enabled,
            },
            (None, true) => PluginStatus::Enabled,
            (None, false) => PluginStatus::Disabled,
        };
        PluginSummary {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            author: manifest.author.clone(),
            description: manifest.description.clone(),
            permissions: info.plugin.effective_permissions(),
            enabled,
            status,
            commands: if enabled {
                info.commands.clone()
            } else {
                Vec::new()
            },
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A plugin cannot poison these (its code never runs while one is held
    // across a panic point), but if our own code ever did, carrying on beats
    // taking every other plugin down with it.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Inner {
    store: PluginStore,
    /// Serialises changes to the plugins folder and `state.json`.
    store_lock: Mutex<()>,
    runtime: Runtime,
    user_id: Arc<Mutex<Option<String>>>,
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
}

#[derive(Clone)]
pub struct PluginManager {
    inner: Arc<Inner>,
}

impl PluginManager {
    /// Opens the plugins folder at `root` (created on first install). Nothing
    /// is loaded yet; call [`PluginManager::activate`].
    pub fn new(root: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let manager = Self {
            inner: Arc::new(Inner {
                store: PluginStore::new(root.as_ref()),
                store_lock: Mutex::new(()),
                runtime: Runtime::new(limits)?,
                user_id: Arc::new(Mutex::new(None)),
                entries: Mutex::new(BTreeMap::new()),
            }),
        };
        manager.refresh();
        Ok(manager)
    }

    /// The Matrix id plugins with the `user-id` permission see.
    pub fn set_user_id(&self, user_id: Option<String>) {
        *lock(&self.inner.user_id) = user_id;
    }

    /// Re-reads the plugins folder. Plugins that did not change keep their
    /// running instance; new ones appear, removed ones go.
    pub fn refresh(&self) {
        let installed = {
            // Not while an install has the old folder removed and the new one
            // not yet in place.
            let _store = lock(&self.inner.store_lock);
            self.inner.store.list()
        };
        let mut updated = Vec::new();
        {
            let mut entries = lock(&self.inner.entries);
            entries.retain(|id, _| installed.iter().any(|p| &p.manifest.id == id));
            for plugin in installed {
                match entries.get(&plugin.manifest.id) {
                    Some(entry) => {
                        let mut info = entry.info();
                        if info.plugin.manifest != plugin.manifest {
                            // Updated on disk: start from a clean slate.
                            info.reset();
                            updated.push(entry.clone());
                        }
                        info.plugin = plugin;
                    }
                    None => {
                        entries.insert(plugin.manifest.id.clone(), Arc::new(Entry::new(plugin)));
                    }
                }
            }
        }
        // Dropping an instance waits for its call in flight, so it happens
        // after the locks that `summaries` and `commands` need are released.
        for entry in updated {
            *lock(&entry.instance) = None;
        }
    }

    fn entries(&self) -> Vec<Arc<Entry>> {
        lock(&self.inner.entries).values().cloned().collect()
    }

    fn entry(&self, id: &str) -> Option<Arc<Entry>> {
        lock(&self.inner.entries).get(id).cloned()
    }

    /// Loads every enabled plugin so their commands are registered. A plugin
    /// that fails to load is marked crashed; the others are unaffected.
    pub fn activate(&self) {
        for entry in self.entries() {
            if !entry.info().plugin.state.enabled {
                continue;
            }
            let mut instance = lock(&entry.instance);
            if let Err(err) = self.ensure_loaded(&entry, &mut instance) {
                self.record_fault(&entry, &mut instance, format!("{err:#}"));
            }
        }
    }

    pub fn summaries(&self) -> Vec<PluginSummary> {
        self.entries().iter().map(|e| e.summary()).collect()
    }

    /// All commands of enabled plugins, sorted by name. When two plugins
    /// register the same name the one with the smaller plugin id wins.
    pub fn commands(&self) -> Vec<RegisteredCommand> {
        let mut commands: Vec<RegisteredCommand> = Vec::new();
        for entry in self.entries() {
            let info = entry.info();
            if !info.plugin.state.enabled
                || !info
                    .plugin
                    .effective_permissions()
                    .contains(&Permission::Commands)
            {
                continue;
            }
            for spec in &info.commands {
                if commands.iter().all(|c| c.spec.name != spec.name) {
                    commands.push(RegisteredCommand {
                        plugin_id: info.plugin.manifest.id.clone(),
                        plugin_name: info.plugin.manifest.name.clone(),
                        spec: spec.clone(),
                    });
                }
            }
        }
        commands.sort_by(|a, b| a.spec.name.cmp(&b.spec.name));
        commands
    }

    pub fn has_command(&self, name: &str) -> bool {
        self.commands().iter().any(|c| c.spec.name == name)
    }

    // ---- installing -------------------------------------------------------

    pub fn inspect(&self, path: &Path) -> Result<Candidate> {
        self.inner.store.inspect(path)
    }

    /// Installs `candidate` with the permissions it lists and starts it.
    pub fn install(&self, candidate: &Candidate) -> Result<()> {
        let id = &candidate.manifest.id;
        {
            // Waits for a call in flight, so the old version is not running
            // (or writing its data) while its files are replaced.
            let existing = self.entry(id);
            let mut instance = existing.as_ref().map(|entry| lock(&entry.instance));
            if let Some(instance) = instance.as_mut() {
                **instance = None;
            }
            let _store = lock(&self.inner.store_lock);
            self.inner.store.install(candidate)?;
        }
        self.refresh();
        let entry = self.entry(id).context("plugin is not installed")?;
        let mut instance = lock(&entry.instance);
        // The code may differ even when the manifest does not.
        *instance = None;
        let enabled = {
            let mut info = entry.info();
            info.reset();
            info.plugin.state.enabled
        };
        if enabled && let Err(err) = self.ensure_loaded(&entry, &mut instance) {
            self.record_fault(&entry, &mut instance, format!("{err:#}"));
        }
        Ok(())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        {
            let _store = lock(&self.inner.store_lock);
            self.inner.store.set_enabled(id, enabled)?;
        }
        self.refresh();
        let entry = self.entry(id).context("plugin is not installed")?;
        let mut instance = lock(&entry.instance);
        {
            let mut info = entry.info();
            info.consecutive_faults = 0;
            info.last_fault = None;
            if !enabled {
                info.commands.clear();
            }
        }
        if enabled {
            if let Err(err) = self.ensure_loaded(&entry, &mut instance) {
                self.record_fault(&entry, &mut instance, format!("{err:#}"));
            }
        } else {
            *instance = None;
        }
        Ok(())
    }

    pub fn uninstall(&self, id: &str) -> Result<()> {
        {
            // Waits for a call in flight, so no instance outlives its files.
            let existing = self.entry(id);
            let mut instance = existing.as_ref().map(|entry| lock(&entry.instance));
            if let Some(instance) = instance.as_mut() {
                **instance = None;
            }
            let _store = lock(&self.inner.store_lock);
            self.inner.store.uninstall(id)?;
            // A call already waiting for the instance must not restart it.
            if let Some(entry) = &existing {
                entry.info().plugin.state.enabled = false;
            }
        }
        self.refresh();
        Ok(())
    }

    // ---- running ----------------------------------------------------------

    /// Runs `/name args` in `room_id` through the plugin that registered it.
    pub fn run_command(&self, room_id: &str, name: &str, args: &str) -> CommandOutcome {
        let Some(entry) = self.owner_of(name) else {
            return CommandOutcome::Unknown;
        };
        let invocation = CommandInvocation {
            name: name.to_owned(),
            args: args.trim().to_owned(),
            room_id: room_id.to_owned(),
        };
        let mut instance = lock(&entry.instance);
        // Switched off or removed while we waited.
        if !entry.info().plugin.state.enabled {
            return CommandOutcome::Unknown;
        }
        let result = self
            .ensure_loaded(&entry, &mut instance)
            .map_err(|err| format!("{err:#}"))
            .and_then(|()| match instance.as_mut() {
                Some(plugin) => plugin.on_command(&invocation).map_err(|e| e.to_string()),
                None => Err("the plugin is not running".into()),
            });
        match result {
            Ok((reply, effects)) => {
                self.record_success(&entry);
                let actions = self.actions(&entry, effects);
                match reply {
                    CommandReply::Send(body) => CommandOutcome::Send { body, actions },
                    CommandReply::Handled => CommandOutcome::Handled { actions },
                    CommandReply::Failed(message) => CommandOutcome::Failed { message, actions },
                }
            }
            Err(reason) => {
                let name = entry.info().plugin.manifest.name.clone();
                self.record_fault(&entry, &mut instance, reason.clone());
                CommandOutcome::Failed {
                    message: format!("{name}: {reason}"),
                    actions: Vec::new(),
                }
            }
        }
    }

    fn owner_of(&self, name: &str) -> Option<Arc<Entry>> {
        let owner = self
            .commands()
            .into_iter()
            .find(|c| c.spec.name == name)?
            .plugin_id;
        self.entry(&owner)
    }

    /// Hands a message to every enabled plugin that may read messages and
    /// returns what they asked for. A failing plugin is skipped.
    pub fn dispatch_message(&self, event: &MessageEvent) -> Vec<Action> {
        let mut actions = Vec::new();
        for entry in self.entries() {
            {
                let info = entry.info();
                if !info.plugin.state.enabled
                    || !info
                        .plugin
                        .effective_permissions()
                        .contains(&Permission::ReadMessages)
                {
                    continue;
                }
            }
            let mut instance = lock(&entry.instance);
            if !entry.info().plugin.state.enabled {
                continue;
            }
            let result = self
                .ensure_loaded(&entry, &mut instance)
                .map_err(|err| format!("{err:#}"))
                .and_then(|()| match instance.as_mut() {
                    Some(plugin) => plugin.on_message(event).map_err(|e| e.to_string()),
                    None => Err("the plugin is not running".into()),
                });
            match result {
                Ok(effects) => {
                    self.record_success(&entry);
                    actions.extend(self.actions(&entry, effects));
                }
                Err(reason) => self.record_fault(&entry, &mut instance, reason),
            }
        }
        actions
    }

    fn actions(&self, entry: &Entry, effects: Vec<Effect>) -> Vec<Action> {
        let info = entry.info();
        effects
            .into_iter()
            .map(|effect| Action {
                plugin_id: info.plugin.manifest.id.clone(),
                plugin_name: info.plugin.manifest.name.clone(),
                effect,
            })
            .collect()
    }

    /// Creates the instance if there is none. Called with the instance lock held.
    fn ensure_loaded(
        &self,
        entry: &Entry,
        instance: &mut MutexGuard<'_, Option<LoadedPlugin>>,
    ) -> Result<()> {
        if instance.is_some() {
            return Ok(());
        }
        let plugin = entry.info().plugin.clone();
        if !plugin.state.enabled {
            bail!("the plugin is disabled");
        }
        let path = plugin.entry_path();
        let meta = fs::symlink_metadata(&path).context("the plugin file is missing")?;
        if !meta.is_file() || meta.len() > MAX_WASM_BYTES {
            bail!("the plugin file is not usable");
        }
        let wasm = fs::read(&path).context("could not read the plugin file")?;
        let config = HostConfig {
            plugin_id: plugin.manifest.id.clone(),
            permissions: plugin.effective_permissions().into_iter().collect(),
            user_id: self.inner.user_id.clone(),
            send_limit: entry.send_limit.clone(),
            notify_limit: entry.notify_limit.clone(),
            storage_path: plugin.data_dir().join("storage.json"),
            max_effects_per_call: MAX_EFFECTS_PER_CALL,
        };
        let loaded = self.inner.runtime.load(&wasm, config)?;
        entry.info().commands = loaded.commands().to_vec();
        **instance = Some(loaded);
        Ok(())
    }

    fn record_success(&self, entry: &Entry) {
        entry.info().consecutive_faults = 0;
    }

    /// Drops the (possibly poisoned) instance, remembers why, and switches the
    /// plugin off after too many failures in a row. Its commands stay
    /// registered, so running one again starts a fresh instance.
    fn record_fault(
        &self,
        entry: &Entry,
        instance: &mut MutexGuard<'_, Option<LoadedPlugin>>,
        reason: String,
    ) {
        **instance = None;
        let (id, switch_off) = {
            let mut info = entry.info();
            info.consecutive_faults += 1;
            info.last_fault = Some(reason.clone());
            (
                info.plugin.manifest.id.clone(),
                info.consecutive_faults >= MAX_CONSECUTIVE_FAULTS,
            )
        };
        tracing::warn!(plugin = %id, "plugin call failed: {reason}");
        if switch_off {
            let _store = lock(&self.inner.store_lock);
            if let Err(err) = self.inner.store.set_enabled(&id, false) {
                tracing::warn!(plugin = %id, "could not switch the plugin off: {err:#}");
            }
            entry.info().plugin.state.enabled = false;
        }
    }
}
