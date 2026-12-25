#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! The WebAssembly sandbox: one engine, one store per plugin instance.
//!
//! Every call into a plugin runs with a fuel budget (deterministic: counts
//! instructions) and a wall-clock limit, and each store caps memory growth. The
//! clock is enforced twice: an epoch deadline traps wasm that is still
//! computing, and a timeout abandons a call that waits inside a WASI function
//! (a sleeping plugin executes no instructions). A plugin that exceeds any limit
//! gets a [`CallError`]; nothing a plugin does unwinds into the application.

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context as _, Result};
#[cfg(not(target_family = "wasm"))]
use wasmtime::component::{Component, HasSelf, Linker};
#[cfg(not(target_family = "wasm"))]
use wasmtime::{Cache, CacheConfig, Config, Engine, Store, StoreLimitsBuilder, Trap};

use crate::api::{
    CallDevice, CommandInvocation, CommandReply, CommandSpec, Effect, MessageEvent, PageReport,
    PluginEvent,
};
#[cfg(not(target_family = "wasm"))]
use crate::bindings::Plugin;
#[cfg(not(target_family = "wasm"))]
use crate::bindings::diddy::plugin::types as wit;
use crate::host::HostConfig;
#[cfg(not(target_family = "wasm"))]
use crate::host::HostState;
use crate::manifest::{Permission, validate_command_name};

/// The signed macOS app runs under the hardened runtime, which forbids making
/// memory executable without an entitlement that would weaken the whole app.
/// There plugins run in wasmtime's Pulley interpreter, which needs none. iOS allows it to no app.
const INTERPRET: bool = cfg!(any(target_os = "macos", target_os = "ios"));

/// How often the epoch ticker advances. Wall-clock limits are rounded up to it.
const EPOCH_TICK: Duration = Duration::from_millis(10);
/// Compiled plugins on disk; the ones used longest ago go first.
const CACHE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_COMMANDS_PER_PLUGIN: usize = 32;
const MAX_TEXT_BYTES: usize = 256;

/// Resource limits for a plugin. The defaults suit chat plugins: a call may
/// run for a fraction of a second, and memory is small.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Wasm instructions (roughly) one call may execute.
    pub fuel_per_call: u64,
    /// Real time one call may take, whatever the fuel says.
    pub wall_clock_per_call: Duration,
    /// Linear memory a plugin may grow to, in bytes.
    pub memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel_per_call: 200_000_000,
            wall_clock_per_call: Duration::from_secs(2),
            memory_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Why a call into a plugin failed. After any of these the instance is gone:
/// a trapped component cannot be entered again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallError {
    /// The fuel budget ran out (an endless or very long computation).
    OutOfFuel,
    /// The wall-clock deadline passed.
    Timeout,
    /// Any other trap: `unreachable`, a panic, out-of-bounds access, a
    /// failed memory allocation, a malformed return value, …
    Trapped(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::OutOfFuel => f.write_str("the plugin used up its compute budget"),
            CallError::Timeout => f.write_str("the plugin took too long"),
            CallError::Trapped(reason) => write!(f, "the plugin crashed: {reason}"),
        }
    }
}

impl std::error::Error for CallError {}

#[cfg(not(target_family = "wasm"))]
impl CallError {
    fn from_wasmtime(err: wasmtime::Error) -> Self {
        match err.downcast_ref::<Trap>() {
            Some(Trap::OutOfFuel) => CallError::OutOfFuel,
            Some(Trap::Interrupt) => CallError::Timeout,
            _ => CallError::Trapped(first_line(&format!("{err:#}"))),
        }
    }
}

/// `wasmtime::Error` is not a `std::error::Error`; this keeps its message chain.
#[cfg(not(target_family = "wasm"))]
fn wt<T>(result: wasmtime::Result<T>) -> Result<T> {
    result.map_err(|err| anyhow::anyhow!("{err:#}"))
}

#[cfg(not(target_family = "wasm"))]
fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect()
}

/// The wasmtime engine plus what enforces the time limit. Cheap to clone; its
/// threads stop when the last clone and the last plugin are dropped.
#[derive(Clone)]
#[cfg(not(target_family = "wasm"))]
pub struct Runtime {
    engine: Engine,
    limits: Limits,
    linker: Arc<Linker<HostState>>,
    clock: Arc<Clock>,
}

#[cfg(not(target_family = "wasm"))]
/// The compiled plugins in `folder`, which only the user may read and change: what is in there
/// runs as part of Diddy. Wasmtime names a file after the plugin's bytes, the engine's version
/// and its settings, so an update never runs old code.
fn open_cache(folder: &Path) -> Result<Cache> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    let mut config = CacheConfig::new();
    config
        .with_directory(std::path::absolute(folder)?)
        .with_files_total_size_soft_limit(CACHE_BYTES);
    wt(Cache::new(config))
}

#[cfg(not(target_family = "wasm"))]
impl Runtime {
    pub fn new(limits: Limits) -> Result<Self> {
        Self::with_cache(limits, None)
    }

    /// As [`Runtime::new`]; keeps compiled plugins in the folder `cache`. Without a usable
    /// folder every start compiles them again.
    pub fn with_cache(limits: Limits, cache: Option<&Path>) -> Result<Self> {
        let mut config = Config::new();
        config.cache(cache.and_then(|folder| {
            open_cache(folder)
                .inspect_err(|err| tracing::warn!("no cache for compiled plugins: {err:#}"))
                .ok()
        }));
        config.consume_fuel(true);
        config.epoch_interruption(true);
        config.wasm_component_model(true);
        if INTERPRET {
            // All Macs and phones Diddy runs on are 64-bit and little-endian.
            wt(config.target("pulley64").map(drop))?;
        }
        let engine = wt(Engine::new(&config)).context("could not start the WebAssembly engine")?;

        let mut linker = Linker::new(&engine);
        wt(wasmtime_wasi::p2::add_to_linker_async(&mut linker))?;
        wt(Plugin::add_to_linker::<HostState, HasSelf<HostState>>(
            &mut linker,
            |state| state,
        ))?;

        let clock = Arc::new(Clock::start(&engine)?);
        Ok(Self {
            engine,
            limits,
            linker: Arc::new(linker),
            clock,
        })
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Compiles and instantiates a component, then asks it for its commands.
    /// `wasm` is the binary format (callers with text convert it first).
    pub fn load(&self, wasm: &[u8], config: HostConfig) -> Result<LoadedPlugin> {
        let component = wt(Component::new(&self.engine, wasm)).context("not a valid component")?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(self.limits.memory_bytes)
            .instances(8)
            .tables(8)
            .table_elements(100_000)
            .memories(8)
            .build();
        let can_register = config.permissions.contains(&Permission::Commands);
        let mut store = Store::new(&self.engine, HostState::new(config, limits));
        store.limiter(|state| &mut state.limits);
        arm(&mut store, self.limits).context("could not set up the sandbox")?;
        let bindings = self
            .clock
            .run(
                self.limits.wall_clock_per_call,
                Plugin::instantiate_async(&mut store, &component, &self.linker),
            )
            .map_err(anyhow::Error::new)
            .context("the component does not implement diddy:plugin/plugin@1.0.0")?;
        let mut plugin = LoadedPlugin {
            store,
            bindings,
            limits: self.limits,
            commands: Vec::new(),
            clock: self.clock.clone(),
        };
        if can_register {
            plugin.commands = plugin.run_init().map_err(anyhow::Error::new)?;
        }
        Ok(plugin)
    }
}

/// Gives the next call a full fuel budget and deadline.
#[cfg(not(target_family = "wasm"))]
fn arm(store: &mut Store<HostState>, limits: Limits) -> Result<()> {
    wt(store.set_fuel(limits.fuel_per_call))?;
    let ticks = (limits.wall_clock_per_call.as_millis() / EPOCH_TICK.as_millis()).max(1);
    store.set_epoch_deadline(u64::try_from(ticks).unwrap_or(u64::MAX));
    Ok(())
}

/// Enforces the wall-clock limit of plugin calls.
#[cfg(not(target_family = "wasm"))]
struct Clock {
    /// Drives the timeout and the WASI timers a plugin may wait on.
    executor: tokio::runtime::Runtime,
    ticker: EpochTicker,
}

#[cfg(not(target_family = "wasm"))]
impl Clock {
    fn start(engine: &Engine) -> Result<Self> {
        let executor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("plugin-io")
            .enable_all()
            .build()
            .context("could not start the plugin executor")?;
        Ok(Self {
            executor,
            ticker: EpochTicker::start(engine),
        })
    }

    /// Runs a call into a plugin on this thread until it returns or `limit`
    /// has passed.
    fn run<T>(
        &self,
        limit: Duration,
        call: impl Future<Output = wasmtime::Result<T>>,
    ) -> Result<T, CallError> {
        let _ticking = self.ticker.call_started();
        self.executor.block_on(async {
            match tokio::time::timeout(limit, call).await {
                Ok(result) => result.map_err(CallError::from_wasmtime),
                Err(_) => Err(CallError::Timeout),
            }
        })
    }
}

/// Advances the engine's epoch while a plugin call is running and sleeps
/// otherwise, so an idle application has no thread waking up all the time.
#[cfg(not(target_family = "wasm"))]
struct EpochTicker(Arc<TickerShared>);

#[derive(Default)]
#[cfg(not(target_family = "wasm"))]
struct TickerShared {
    state: Mutex<TickerState>,
    wake: Condvar,
}

#[derive(Default)]
#[cfg(not(target_family = "wasm"))]
struct TickerState {
    running_calls: usize,
    shut_down: bool,
}

#[cfg(not(target_family = "wasm"))]
impl TickerShared {
    fn update(&self, change: impl FnOnce(&mut TickerState)) {
        change(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner));
        self.wake.notify_all();
    }
}

#[cfg(not(target_family = "wasm"))]
impl EpochTicker {
    fn start(engine: &Engine) -> Self {
        let shared = Arc::new(TickerShared::default());
        let engine = engine.weak();
        let thread_shared = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("plugin-epoch".into())
            .spawn(move || {
                loop {
                    {
                        let state = thread_shared
                            .state
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        let state = thread_shared
                            .wake
                            .wait_while(state, |s| s.running_calls == 0 && !s.shut_down)
                            .unwrap_or_else(PoisonError::into_inner);
                        if state.shut_down {
                            return;
                        }
                    }
                    std::thread::sleep(EPOCH_TICK);
                    let Some(engine) = engine.upgrade() else {
                        return;
                    };
                    engine.increment_epoch();
                }
            });
        if let Err(err) = spawned {
            // Fuel still bounds every call; only the wall-clock backstop is lost.
            tracing::error!("could not start the plugin epoch thread: {err}");
        }
        Self(shared)
    }

    /// Keeps the epoch advancing until the guard is dropped.
    fn call_started(&self) -> RunningCall<'_> {
        self.0.update(|state| state.running_calls += 1);
        RunningCall(self)
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for EpochTicker {
    fn drop(&mut self) {
        self.0.update(|state| state.shut_down = true);
    }
}

#[cfg(not(target_family = "wasm"))]
struct RunningCall<'a>(&'a EpochTicker);

#[cfg(not(target_family = "wasm"))]
impl Drop for RunningCall<'_> {
    fn drop(&mut self) {
        (self.0).0.update(|state| state.running_calls -= 1);
    }
}

/// A plugin instance that is ready to be called.
#[cfg(not(target_family = "wasm"))]
pub struct LoadedPlugin {
    store: Store<HostState>,
    bindings: Plugin,
    limits: Limits,
    commands: Vec<CommandSpec>,
    clock: Arc<Clock>,
}

#[cfg(not(target_family = "wasm"))]
impl LoadedPlugin {
    /// The slash commands the plugin registered in `init`, validated.
    pub fn commands(&self) -> &[CommandSpec] {
        &self.commands
    }

    fn run_init(&mut self) -> Result<Vec<CommandSpec>, CallError> {
        self.call(None, async |bindings, store| {
            bindings.call_init(store).await
        })
        .map(|(specs, _)| clean_commands(specs))
    }

    /// Delivers a message. Needs the `read-messages` permission, which the
    /// caller checks (a plugin without it is never called).
    pub fn on_message(&mut self, event: &MessageEvent) -> Result<Vec<Effect>, CallError> {
        let event = wit::MessageEvent {
            room_id: event.room_id.clone(),
            event_id: event.event_id.clone(),
            sender: event.sender.clone(),
            sender_name: event.sender_name.clone(),
            kind: event.kind.clone(),
            body: event.body.clone(),
            timestamp_ms: event.timestamp_ms,
            is_own: event.is_own,
        };
        let room = Some(event.room_id.clone());
        self.call(room, async |bindings, store| {
            bindings.call_on_message(store, &event).await
        })
        .map(|((), effects)| effects)
    }

    /// Runs a slash command.
    pub fn on_command(
        &mut self,
        invocation: &CommandInvocation,
    ) -> Result<(CommandReply, Vec<Effect>), CallError> {
        let wit_invocation = wit::CommandInvocation {
            name: invocation.name.clone(),
            args: invocation.args.clone(),
            room_id: invocation.room_id.clone(),
        };
        let room = Some(invocation.room_id.clone());
        let (reply, effects) = self.call(room, async |bindings, store| {
            bindings.call_on_command(store, &wit_invocation).await
        })?;
        let reply = match reply {
            wit::CommandResult::Send(text) => CommandReply::Send(text),
            wit::CommandResult::Handled => CommandReply::Handled,
            wit::CommandResult::Failed(message) => CommandReply::Failed(message),
        };
        Ok((reply, effects))
    }

    /// Delivers an event. The caller checks that the plugin's permissions
    /// cover it. The inner result is the plugin's own answer.
    pub fn on_event(
        &mut self,
        event: &PluginEvent,
    ) -> Result<(Result<(), String>, Vec<Effect>), CallError> {
        let event = wit_event(event);
        self.call(None, async |bindings, store| {
            bindings.call_on_event(store, &event).await
        })
    }

    fn call<T>(
        &mut self,
        room: Option<String>,
        run: impl AsyncFnOnce(&Plugin, &mut Store<HostState>) -> wasmtime::Result<T>,
    ) -> Result<(T, Vec<Effect>), CallError> {
        arm(&mut self.store, self.limits).map_err(|err| CallError::Trapped(err.to_string()))?;
        self.store.data_mut().begin_call(room);
        let result = self.clock.run(
            self.limits.wall_clock_per_call,
            run(&self.bindings, &mut self.store),
        );
        // Storage written before a trap is still flushed; effects are dropped
        // because a crashed call must not half-act.
        let effects = self.store.data_mut().finish_call();
        result.map(|value| (value, effects))
    }
}

#[cfg(not(target_family = "wasm"))]
fn wit_device(device: &CallDevice) -> wit::CallDevice {
    wit::CallDevice {
        user_id: device.user_id.clone(),
        device_id: device.device_id.clone(),
    }
}

#[cfg(not(target_family = "wasm"))]
fn wit_event(event: &PluginEvent) -> wit::PluginEvent {
    match event {
        PluginEvent::CallStarted(call) => wit::PluginEvent::CallStarted(wit::CallInfo {
            room_id: call.room_id.clone(),
            own_user_id: call.own_user_id.clone(),
            own_device_id: call.own_device_id.clone(),
            devices: call.devices.iter().map(wit_device).collect(),
        }),
        PluginEvent::CallDevices(devices) => {
            wit::PluginEvent::CallDevices(devices.iter().map(wit_device).collect())
        }
        PluginEvent::CallEnded => wit::PluginEvent::CallEnded,
        PluginEvent::CallMessage(message) => wit::PluginEvent::CallMessage(wit::CallMessage {
            event_type: message.event_type.clone(),
            sender: message.sender.clone(),
            content: message.content.clone(),
        }),
        PluginEvent::Tick => wit::PluginEvent::Tick,
        PluginEvent::HttpResponse { id, result } => wit::PluginEvent::HttpResponse((
            *id,
            result
                .as_ref()
                .map(|response| wit::HttpResponse {
                    status: response.status,
                    body: response.body.clone(),
                })
                .map_err(Clone::clone),
        )),
        PluginEvent::Page(report) => wit::PluginEvent::Page(match report {
            PageReport::Connected(origin) => wit::PageReport::Connected(origin.clone()),
            PageReport::Message(message) => wit::PageReport::Message(message.clone()),
        }),
        PluginEvent::SettingsChanged => wit::PluginEvent::SettingsChanged,
        PluginEvent::UiAction(action) => wit::PluginEvent::UiAction(wit::UiAction {
            id: action.id.clone(),
            value: action.value.clone(),
        }),
    }
}

/// Drops commands with invalid or repeated names and over-long texts instead
/// of failing the whole plugin: the commands that are fine still work.
#[cfg(not(target_family = "wasm"))]
fn clean_commands(specs: Vec<wit::CommandSpec>) -> Vec<CommandSpec> {
    let mut commands: Vec<CommandSpec> = Vec::new();
    for spec in specs {
        if commands.len() >= MAX_COMMANDS_PER_PLUGIN {
            break;
        }
        let valid = validate_command_name(&spec.name)
            && spec.description.len() <= MAX_TEXT_BYTES
            && spec.usage.len() <= MAX_TEXT_BYTES
            && !spec.description.chars().any(char::is_control)
            && !spec.usage.chars().any(char::is_control);
        if !valid || commands.iter().any(|c| c.name == spec.name) {
            tracing::warn!(command = %spec.name, "ignoring an invalid plugin command");
            continue;
        }
        commands.push(CommandSpec {
            name: spec.name,
            description: spec.description,
            usage: spec.usage,
        });
    }
    commands
}

#[cfg(target_family = "wasm")]
pub use browser::{LoadedPlugin, Runtime};

#[cfg(target_family = "wasm")]
mod browser {
    use super::*;
    pub enum Runtime {}
    pub enum LoadedPlugin {}
    impl Runtime {
        pub fn with_cache(_: Limits, _: Option<&Path>) -> Result<Self> {
            anyhow::bail!("WASI plugins are unavailable in the browser")
        }
        pub fn load(&self, _: &[u8], _: HostConfig) -> Result<LoadedPlugin> {
            match *self {}
        }
    }
    impl LoadedPlugin {
        pub fn commands(&self) -> &[CommandSpec] {
            match *self {}
        }
        pub fn on_message(&mut self, _: &MessageEvent) -> Result<Vec<Effect>, CallError> {
            match *self {}
        }
        pub fn on_command(
            &mut self,
            _: &CommandInvocation,
        ) -> Result<(CommandReply, Vec<Effect>), CallError> {
            match *self {}
        }
        pub fn on_event(
            &mut self,
            _: &PluginEvent,
        ) -> Result<(Result<(), String>, Vec<Effect>), CallError> {
            match *self {}
        }
    }
}
