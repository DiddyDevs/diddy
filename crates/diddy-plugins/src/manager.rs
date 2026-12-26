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
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};

use crate::api::{
    CallInfo, CallPeople, CommandInvocation, CommandReply, CommandSpec, Effect, MessageEvent,
    PluginEvent,
};
use crate::host::{Clock, HostConfig, RateLimiter};
use crate::life::Life;
use crate::manifest::Permission;
use crate::runtime::{Limits, LoadedPlugin, Runtime};
use crate::settings::{self, SettingSpec, SettingValue};
use crate::store::{Builtin, Candidate, InstalledPlugin, MAX_WASM_BYTES, PluginStore};

/// After this many failed calls in a row a plugin is switched off until the
/// user enables it again, so a broken plugin cannot crash on every message.
pub const MAX_CONSECUTIVE_FAULTS: u32 = 3;

/// How long a plugin that nothing needs any more stays loaded: people leave a
/// call and join the next one, and starting a plugin compiles it.
pub const RELEASE_AFTER: Duration = Duration::from_secs(60);

const SEND_BURST: usize = 10;
const SEND_WINDOW: Duration = Duration::from_secs(10);
const NOTIFY_BURST: usize = 5;
const NOTIFY_WINDOW: Duration = Duration::from_secs(10);
/// Call messages: a video change, its answers to late joiners, drift
/// corrections; a person seeking around sends a few per second.
const CALL_BURST: usize = 40;
const CALL_WINDOW: Duration = Duration::from_secs(10);
const HTTP_BURST: usize = 10;
const HTTP_WINDOW: Duration = Duration::from_secs(60);
/// Loading a video in the player takes a handful of page messages, a view and
/// a call message.
const MAX_EFFECTS_PER_CALL: usize = 32;

/// Something a plugin asked for, with who asked.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub plugin_id: String,
    pub plugin_name: String,
    pub effect: Effect,
}

/// What running a slash command amounts to.
#[derive(Clone, Debug, PartialEq)]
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
    /// Its manifest cannot be used: it does not run until an update fixes it.
    Broken {
        reason: String,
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
    /// What the plugin may do: what it asked for and the user granted. If it needs consent,
    /// what it may do once it is switched on.
    pub permissions: Vec<Permission>,
    /// See [`InstalledPlugin::needs_consent`].
    pub needs_consent: bool,
    pub enabled: bool,
    /// Ships with Diddy: it can be switched off but not removed.
    pub built_in: bool,
    pub status: PluginStatus,
    pub commands: Vec<CommandSpec>,
    /// To-device event types it exchanges in calls; empty without `call`.
    pub call_events: Vec<String>,
    /// Hosts it fetches from; empty without `network`.
    pub hosts: Vec<String>,
    /// Hosts its page may embed in frames; empty without `page`.
    pub frame_hosts: Vec<String>,
    /// Its settings with the user's values.
    pub settings: Vec<PluginSetting>,
}

/// A setting of a plugin and its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSetting {
    pub spec: SettingSpec,
    pub value: SettingValue,
}

/// What delivering an event amounts to.
#[derive(Debug, Default, PartialEq)]
pub struct Dispatch {
    pub actions: Vec<Action>,
    /// The answer of each plugin that got the event, by plugin name. A
    /// plugin that failed answers with why.
    pub replies: Vec<(String, Result<(), String>)>,
}

impl Dispatch {
    fn extend(&mut self, other: Dispatch) {
        self.actions.extend(other.actions);
        self.replies.extend(other.replies);
    }
}

struct EntryInfo {
    plugin: InstalledPlugin,
    commands: Vec<CommandSpec>,
    consecutive_faults: u32,
    last_fault: Option<String>,
    life: Life,
}

impl EntryInfo {
    /// Forgets everything learnt from running the plugin.
    fn reset(&mut self) {
        self.commands.clear();
        self.consecutive_faults = 0;
        self.last_fault = None;
        self.life.stopped();
    }

    /// Commands are registered by running the plugin, and one that reads messages may remember
    /// them: such a plugin runs from the start and stays.
    fn resident(&self) -> bool {
        self.may(Permission::Commands) || self.may(Permission::ReadMessages)
    }

    fn may(&self, permission: Permission) -> bool {
        self.plugin.state.enabled && self.plugin.effective_permissions().contains(&permission)
    }
}

/// A plugin that is loaded, with the engine it runs on: the engine lives as long as the last
/// plugin.
struct Instance {
    plugin: LoadedPlugin,
    _engine: Arc<Runtime>,
}

struct Entry {
    info: Mutex<EntryInfo>,
    /// Held for the duration of a call; `None` until loaded, after a crash and
    /// while nothing needs the plugin, see [`PluginManager::release_idle`].
    instance: Mutex<Option<Instance>>,
    send_limit: Arc<Mutex<RateLimiter>>,
    notify_limit: Arc<Mutex<RateLimiter>>,
    call_limit: Arc<Mutex<RateLimiter>>,
    http_limit: Arc<Mutex<RateLimiter>>,
    next_request: Arc<AtomicU64>,
    /// The plugin's settings with their values, shared with its instance's host state.
    settings: Arc<Mutex<Vec<(String, SettingValue)>>>,
}

impl Entry {
    fn new(plugin: InstalledPlugin) -> Self {
        let settings = settings::values(&plugin.manifest.settings, &plugin.state.settings);
        Self {
            info: Mutex::new(EntryInfo {
                plugin,
                commands: Vec::new(),
                consecutive_faults: 0,
                last_fault: None,
                life: Life::default(),
            }),
            instance: Mutex::new(None),
            send_limit: Arc::new(Mutex::new(RateLimiter::new(SEND_BURST, SEND_WINDOW))),
            notify_limit: Arc::new(Mutex::new(RateLimiter::new(NOTIFY_BURST, NOTIFY_WINDOW))),
            call_limit: Arc::new(Mutex::new(RateLimiter::new(CALL_BURST, CALL_WINDOW))),
            http_limit: Arc::new(Mutex::new(RateLimiter::new(HTTP_BURST, HTTP_WINDOW))),
            next_request: Arc::new(AtomicU64::new(1)),
            settings: Arc::new(Mutex::new(settings)),
        }
    }

    /// Recomputes the values the instance reads from the manifest and the stored ones.
    fn update_settings(&self) {
        let values = {
            let info = self.info();
            settings::values(&info.plugin.manifest.settings, &info.plugin.state.settings)
        };
        *lock(&self.settings) = values;
    }

    fn info(&self) -> MutexGuard<'_, EntryInfo> {
        lock(&self.info)
    }

    fn summary(&self) -> PluginSummary {
        let info = self.info();
        let manifest = &info.plugin.manifest;
        let enabled = info.plugin.state.enabled;
        let status = match (&info.plugin.broken, &info.last_fault, enabled) {
            (Some(reason), _, _) => PluginStatus::Broken {
                reason: reason.clone(),
            },
            (None, Some(reason), _) => PluginStatus::Crashed {
                reason: reason.clone(),
                disabled: !enabled,
            },
            (None, None, true) => PluginStatus::Enabled,
            (None, None, false) => PluginStatus::Disabled,
        };
        let needs_consent = info.plugin.needs_consent();
        let permissions = if needs_consent {
            manifest.permissions.clone()
        } else {
            info.plugin.effective_permissions()
        };
        let listed = |permission, list: &Vec<String>| {
            if permissions.contains(&permission) {
                list.clone()
            } else {
                Vec::new()
            }
        };
        PluginSummary {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            author: manifest.author.clone(),
            description: manifest.description.clone(),
            call_events: listed(Permission::Call, &manifest.call_events),
            hosts: listed(Permission::Network, &manifest.hosts),
            frame_hosts: listed(Permission::Page, &manifest.frame_hosts),
            settings: manifest
                .settings
                .iter()
                .map(|spec| PluginSetting {
                    spec: spec.clone(),
                    value: spec.value_of(info.plugin.state.settings.get(&spec.id)),
                })
                .collect(),
            permissions,
            needs_consent,
            enabled,
            built_in: info.plugin.builtin.is_some(),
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
    limits: Limits,
    /// The WebAssembly engine, started by the first plugin that is loaded and
    /// gone with the last: it costs threads, memory and time that nobody
    /// without a running plugin needs.
    runtime: Mutex<Weak<Runtime>>,
    user_id: Arc<Mutex<Option<String>>>,
    clock: Clock,
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
    /// See [`PluginStore::state_problem`], as of the last refresh.
    state_problem: Mutex<Option<String>>,
    /// The user's call, shared with every instance's host state.
    call: Arc<Mutex<Option<CallInfo>>>,
    /// Names and keys of the people in it, shared the same way.
    people: Arc<Mutex<CallPeople>>,
}

#[derive(Clone)]
pub struct PluginManager {
    inner: Arc<Inner>,
}

impl PluginManager {
    /// Opens the plugins folder at `root` (created on first install). Nothing
    /// is loaded yet; call [`PluginManager::activate`].
    pub fn new(root: impl AsRef<Path>, limits: Limits) -> Self {
        Self::with_builtins(root, limits, Vec::new())
    }

    /// As [`PluginManager::new`], with the plugins that ship with Diddy.
    pub fn with_builtins(root: impl AsRef<Path>, limits: Limits, builtins: Vec<Builtin>) -> Self {
        let manager = Self {
            inner: Arc::new(Inner {
                store: PluginStore::with_builtins(root.as_ref(), builtins),
                store_lock: Mutex::new(()),
                limits,
                runtime: Mutex::new(Weak::new()),
                user_id: Arc::new(Mutex::new(None)),
                clock: Clock::default(),
                entries: Mutex::new(BTreeMap::new()),
                state_problem: Mutex::new(None),
                call: Arc::new(Mutex::new(None)),
                people: Arc::new(Mutex::new(CallPeople::default())),
            }),
        };
        manager.refresh();
        manager
    }

    /// The engine, started on first use. A failure is not remembered: the next
    /// plugin that is loaded tries again.
    fn runtime(&self) -> Result<Arc<Runtime>> {
        let mut running = lock(&self.inner.runtime);
        if let Some(runtime) = running.upgrade() {
            return Ok(runtime);
        }
        let runtime = Arc::new(Runtime::with_cache(
            self.inner.limits,
            Some(&self.compiled_folder()),
        )?);
        *running = Arc::downgrade(&runtime);
        Ok(runtime)
    }

    /// Next to the plugins folder, not in it: plugins and what users put there stay apart from
    /// code that runs outside the sandbox.
    fn compiled_folder(&self) -> PathBuf {
        self.inner.store.root().with_file_name("plugins-compiled")
    }

    /// Puts the time the plugins see forward, for tests of what they do on a timer.
    #[doc(hidden)]
    pub fn advance_clock(&self, by: Duration) {
        self.inner.clock.advance(by);
    }

    /// Whether the WebAssembly engine runs, i.e. a plugin is loaded.
    pub fn engine_started(&self) -> bool {
        lock(&self.inner.runtime).strong_count() > 0
    }

    /// Whether a plugin runs that nothing needs now. The application then
    /// calls [`PluginManager::release_idle`] after [`RELEASE_AFTER`] without
    /// another event for a plugin.
    pub fn has_idle(&self) -> bool {
        let in_call = lock(&self.inner.call).is_some();
        self.entries().iter().any(|entry| {
            let info = entry.info();
            info.life.idle(info.resident(), in_call)
        })
    }

    /// Unloads the plugins that nothing needs now; with the last one goes the
    /// engine. Such a plugin only has something to do in a call, and the next
    /// call starts it again. What it wants to keep is in its storage and its
    /// settings.
    pub fn release_idle(&self) {
        for entry in self.entries() {
            let mut instance = lock(&entry.instance);
            // Looked at with the instance lock: a call that starts now waits
            // for it and then loads the plugin again.
            let in_call = lock(&self.inner.call).is_some();
            let mut info = entry.info();
            if info.life.idle(info.resident(), in_call) {
                info.life.stopped();
                drop(info);
                *instance = None;
            }
        }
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
            *lock(&self.inner.state_problem) = self.inner.store.state_problem();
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
                        // A stand-in may equal the manifest it replaces.
                        if info.plugin.manifest != plugin.manifest
                            || info.plugin.broken != plugin.broken
                        {
                            // Updated on disk: start from a clean slate.
                            info.reset();
                            updated.push(entry.clone());
                        }
                        info.plugin = plugin;
                        drop(info);
                        entry.update_settings();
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

    /// Loads the enabled plugins that have something to do right away: those
    /// with slash commands to register or messages to read. Any other is
    /// loaded by the first event it gets, usually the start of a call. A
    /// plugin that fails to load is marked crashed; the others are unaffected.
    pub fn activate(&self) {
        for entry in self.entries() {
            if !entry.info().resident() {
                continue;
            }
            let mut instance = lock(&entry.instance);
            if let Err(err) = self.ensure_loaded(&entry, &mut instance) {
                self.record_fault(&entry, &mut instance, format!("{err:#}"));
            }
        }
    }

    /// Why nothing is known about the installed plugins and nothing can be changed.
    pub fn state_problem(&self) -> Option<String> {
        lock(&self.inner.state_problem).clone()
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

    #[cfg(target_family = "wasm")]
    pub fn catalog_entry(&self, id: &str) -> Result<Candidate> {
        self.inner.store.from_catalog(id)
    }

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
            entry.info().life.stopped();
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
                Some(running) => running
                    .plugin
                    .on_command(&invocation)
                    .map_err(|e| e.to_string()),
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
                    Some(running) => running.plugin.on_message(event).map_err(|e| e.to_string()),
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

    // ---- calls and events -------------------------------------------------

    /// The user's call changed: started, ended, or somebody joined or left.
    /// Plugins with the `call` permission hear of it.
    pub fn set_call(&self, call: Option<CallInfo>) -> Dispatch {
        let previous = lock(&self.inner.call).clone();
        let same_call = matches!((&previous, &call), (Some(a), Some(b)) if a.room_id == b.room_id
            && a.own_device_id == b.own_device_id);
        let mut dispatch = Dispatch::default();
        if same_call {
            let devices = call.as_ref().map(|c| c.devices.clone()).unwrap_or_default();
            let changed = previous.as_ref().is_some_and(|p| p.devices != devices);
            *lock(&self.inner.call) = call;
            if changed {
                dispatch.extend(self.deliver(&PluginEvent::CallDevices(devices), |info| {
                    info.life.told_call()
                }));
            }
        } else {
            if previous.is_some() {
                dispatch
                    .extend(self.deliver(&PluginEvent::CallEnded, |info| info.life.told_call()));
                for entry in self.entries() {
                    entry.info().life.call_ended();
                }
            }
            *lock(&self.inner.call) = call;
        }
        dispatch.extend(self.sync_call());
        dispatch
    }

    /// What `display-name` and `encrypted-devices` answer from. Never waits for a plugin, so
    /// the application calls it where it learns something, in that order; after a change
    /// that no [`PluginManager::set_call`] announces it calls
    /// [`PluginManager::call_people_changed`].
    pub fn set_call_people(&self, people: CallPeople) {
        *lock(&self.inner.people) = people;
    }

    /// Delivers `call-devices` again, with the list unchanged, to the plugins that know of
    /// the call: what they can ask about its people changed.
    pub fn call_people_changed(&self) -> Dispatch {
        let mut dispatch = Dispatch::default();
        for entry in self.entries() {
            if !entry.info().may(Permission::Call) {
                continue;
            }
            // Looked at with the instance lock: a `call-started` in flight has then been
            // noted, and it may have asked before the change.
            let mut instance = lock(&entry.instance);
            if !entry.info().life.told_call() {
                continue;
            }
            let Some(call) = lock(&self.inner.call).clone() else {
                break;
            };
            let event = PluginEvent::CallDevices(call.devices);
            dispatch.extend(self.call_entry(&entry, &mut instance, &event));
        }
        dispatch
    }

    /// The interface language changed: running plugins get `settings-changed`. One that is
    /// loaded later asks for the language itself.
    pub fn language_changed(&self) -> Dispatch {
        let mut dispatch = Dispatch::default();
        for entry in self.entries() {
            let mut instance = lock(&entry.instance);
            if instance.is_some() {
                dispatch.extend(self.call_entry(
                    &entry,
                    &mut instance,
                    &PluginEvent::SettingsChanged,
                ));
            }
        }
        dispatch
    }

    /// Sets the user's value of the plugin's setting `key` and tells the plugin when it
    /// changed and the plugin runs. Fails for a setting the manifest does not declare or a value of the wrong kind.
    pub fn set_setting(&self, plugin_id: &str, key: &str, value: SettingValue) -> Result<Dispatch> {
        let entry = self.entry(plugin_id).context("plugin is not installed")?;
        let (stored, changed) = {
            let info = entry.info();
            let spec = info
                .plugin
                .manifest
                .settings
                .iter()
                .find(|spec| spec.id == key)
                .with_context(|| format!("the plugin has no setting {key}"))?;
            if !spec.accepts(&value) {
                bail!("{key} cannot take that value");
            }
            // Stored as it will be read (clamped, on a step).
            let stored = spec.value_of(Some(&value.to_json()));
            let current = spec.value_of(info.plugin.state.settings.get(key));
            let changed = stored != current;
            (stored, changed)
        };
        {
            let _store = lock(&self.inner.store_lock);
            self.inner
                .store
                .set_setting(plugin_id, key, stored.to_json())?;
        }
        entry
            .info()
            .plugin
            .state
            .settings
            .insert(key.to_owned(), stored.to_json());
        entry.update_settings();
        let mut dispatch = Dispatch::default();
        if changed && entry.info().plugin.state.enabled {
            let mut instance = lock(&entry.instance);
            // One that is loaded later reads its settings itself.
            if instance.is_some() {
                dispatch.extend(self.call_entry(
                    &entry,
                    &mut instance,
                    &PluginEvent::SettingsChanged,
                ));
            }
        }
        Ok(dispatch)
    }

    /// Tells plugins that were loaded (or restarted) during a call about it.
    /// Cheap when there is nothing to tell; call it after enabling or
    /// installing a plugin.
    pub fn sync_call(&self) -> Dispatch {
        let Some(call) = lock(&self.inner.call).clone() else {
            return Dispatch::default();
        };
        let mut dispatch = Dispatch::default();
        for entry in self.entries() {
            let wants = {
                let info = entry.info();
                info.may(Permission::Call) && !info.life.told_call()
            };
            if !wants {
                continue;
            }
            let mut instance = lock(&entry.instance);
            let event = PluginEvent::CallStarted(call.clone());
            dispatch.extend(self.call_entry(&entry, &mut instance, &event));
            // Also after a failure: the next instance is told again.
            if instance.is_some() {
                entry.info().life.call_started();
            }
        }
        dispatch
    }

    /// Broadcasts a call message to the plugins that listed its type.
    /// Events with one recipient go through [`PluginManager::dispatch_to`].
    pub fn dispatch_event(&self, event: &PluginEvent) -> Dispatch {
        let mut dispatch = self.sync_call();
        match event {
            PluginEvent::CallMessage(message) => {
                dispatch.extend(self.deliver(event, |info| {
                    info.life.told_call()
                        && info.may(Permission::Call)
                        && info
                            .plugin
                            .manifest
                            .call_events
                            .contains(&message.event_type)
                }));
            }
            PluginEvent::Page(_)
            | PluginEvent::UiAction(_)
            | PluginEvent::CallStarted(_)
            | PluginEvent::CallDevices(_)
            | PluginEvent::CallEnded
            | PluginEvent::Tick
            | PluginEvent::HttpResponse { .. }
            | PluginEvent::SettingsChanged => {
                tracing::warn!("plugin event dispatched the wrong way: {event:?}");
            }
        }
        dispatch
    }

    /// Hands a tick, HTTP answer, page report or UI action to its owner.
    pub fn dispatch_to(&self, plugin_id: &str, event: &PluginEvent) -> Dispatch {
        let mut dispatch = self.sync_call();
        let permission = match event {
            PluginEvent::Page(_) | PluginEvent::UiAction(_) => {
                // Keep the effects of synchronising the call, but only the addressed
                // event can answer a dialog, even if another plugin just started.
                dispatch.replies.clear();
                Permission::Page
            }
            PluginEvent::Tick => Permission::Call,
            PluginEvent::HttpResponse { .. } => Permission::Network,
            _ => {
                tracing::warn!("plugin event dispatched the wrong way: {event:?}");
                return dispatch;
            }
        };
        if let Some(entry) = self.entry(plugin_id) {
            if !entry.info().may(permission) {
                return dispatch;
            }
            let mut instance = lock(&entry.instance);
            // A tick or an answer for an instance that is gone: the next one asks again.
            if matches!(event, PluginEvent::Tick | PluginEvent::HttpResponse { .. })
                && instance.is_none()
            {
                return dispatch;
            }
            dispatch.extend(self.call_entry(&entry, &mut instance, event));
        }
        dispatch
    }

    /// Delivers `event` to the enabled plugins `wanted` picks.
    fn deliver(&self, event: &PluginEvent, wanted: impl Fn(&EntryInfo) -> bool) -> Dispatch {
        let mut dispatch = Dispatch::default();
        for entry in self.entries() {
            if !wanted(&entry.info()) {
                continue;
            }
            let mut instance = lock(&entry.instance);
            dispatch.extend(self.call_entry(&entry, &mut instance, event));
        }
        dispatch
    }

    /// One call of `on-event`, with the instance lock held.
    fn call_entry(
        &self,
        entry: &Entry,
        instance: &mut MutexGuard<'_, Option<Instance>>,
        event: &PluginEvent,
    ) -> Dispatch {
        let name = entry.info().plugin.manifest.name.clone();
        let mut dispatch = Dispatch::default();
        // Switched off or removed while we waited.
        if !entry.info().plugin.state.enabled {
            return dispatch;
        }
        let result = self
            .ensure_loaded(entry, instance)
            .map_err(|err| format!("{err:#}"))
            .and_then(|()| match instance.as_mut() {
                Some(running) => running.plugin.on_event(event).map_err(|e| e.to_string()),
                None => Err("the plugin is not running".into()),
            });
        match result {
            Ok((reply, effects)) => {
                self.record_success(entry);
                if let Err(reason) = &reply {
                    tracing::debug!(plugin = %name, "plugin refused an event: {reason}");
                }
                dispatch.actions = self.actions(entry, effects);
                dispatch.replies.push((name, reply));
            }
            Err(reason) => {
                self.record_fault(entry, instance, reason.clone());
                dispatch
                    .replies
                    .push((name.clone(), Err(format!("{name}: {reason}"))));
            }
        }
        dispatch
    }

    /// Creates the instance if there is none. Called with the instance lock held.
    fn ensure_loaded(
        &self,
        entry: &Entry,
        instance: &mut MutexGuard<'_, Option<Instance>>,
    ) -> Result<()> {
        if instance.is_some() {
            return Ok(());
        }
        let plugin = entry.info().plugin.clone();
        if !plugin.state.enabled {
            bail!("the plugin is disabled");
        }
        let wasm = match plugin.builtin {
            Some(wasm) => wasm.to_vec(),
            #[cfg(target_family = "wasm")]
            None if crate::store::catalog().contains(&plugin.manifest) => {
                plugin.manifest.id.as_bytes().to_vec()
            }
            None => {
                let path = plugin.entry_path();
                let meta = fs::symlink_metadata(&path).context("the plugin file is missing")?;
                if !meta.is_file() || meta.len() > MAX_WASM_BYTES {
                    bail!("the plugin file is not usable");
                }
                fs::read(&path).context("could not read the plugin file")?
            }
        };
        let config = HostConfig {
            plugin_id: plugin.manifest.id.clone(),
            permissions: plugin.effective_permissions().into_iter().collect(),
            user_id: self.inner.user_id.clone(),
            send_limit: entry.send_limit.clone(),
            notify_limit: entry.notify_limit.clone(),
            storage_path: plugin.data_dir().join("storage.json"),
            max_effects_per_call: MAX_EFFECTS_PER_CALL,
            call: self.inner.call.clone(),
            people: self.inner.people.clone(),
            call_events: plugin.manifest.call_events.clone(),
            hosts: plugin.manifest.hosts.clone(),
            call_limit: entry.call_limit.clone(),
            http_limit: entry.http_limit.clone(),
            next_request: entry.next_request.clone(),
            settings: entry.settings.clone(),
            clock: self.inner.clock.clone(),
        };
        let engine = self.runtime()?;
        let loaded = engine.load(&wasm, config)?;
        {
            let mut info = entry.info();
            info.commands = loaded.commands().to_vec();
            info.life.started();
        }
        **instance = Some(Instance {
            plugin: loaded,
            _engine: engine,
        });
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
        instance: &mut MutexGuard<'_, Option<Instance>>,
        reason: String,
    ) {
        **instance = None;
        let (id, switch_off) = {
            let mut info = entry.info();
            info.life.stopped();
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
