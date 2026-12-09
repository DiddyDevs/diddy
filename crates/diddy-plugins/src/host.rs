//! The state behind one plugin instance and the host functions it can call.
//!
//! Every function checks the permission before doing anything. A denied call
//! returns an error string to the plugin instead of trapping, so a plugin that
//! probes for a feature keeps running.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::StoreLimits;
use wasmtime::component::ResourceTable;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::api::Effect;
use crate::bindings::diddy::plugin::host::{Host, LogLevel};
use crate::bindings::diddy::plugin::types::Host as TypesHost;
use crate::manifest::Permission;
use crate::storage::Storage;

/// Longest log line, in bytes, that reaches the application log.
const MAX_LOG_BYTES: usize = 1024;
/// Longest message body a plugin may send, in bytes. Matrix events are limited
/// to 64 KiB in total.
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024;
const MAX_NOTIFICATION_TITLE_BYTES: usize = 128;
const MAX_NOTIFICATION_BODY_BYTES: usize = 1024;

/// A sliding-window rate limit: at most `max` events per `window`.
///
/// Shared by all instances of a plugin, so a plugin that crashes and restarts
/// cannot reset its budget, and a loop between two plugins that answer each
/// other's messages is cut off.
#[derive(Debug)]
pub struct RateLimiter {
    max: usize,
    window: Duration,
    events: VecDeque<Instant>,
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            max,
            window,
            events: VecDeque::new(),
        }
    }

    /// Records an event at `now` if the budget allows it.
    pub fn allow(&mut self, now: Instant) -> bool {
        while let Some(first) = self.events.front() {
            if now.saturating_duration_since(*first) >= self.window {
                self.events.pop_front();
            } else {
                break;
            }
        }
        if self.events.len() >= self.max {
            return false;
        }
        self.events.push_back(now);
        true
    }
}

/// What a plugin instance needs from the outside. Cloned per instance; the
/// parts that outlive a crash (rate limits, the user id) are shared.
#[derive(Clone)]
pub struct HostConfig {
    pub plugin_id: String,
    pub permissions: HashSet<Permission>,
    pub user_id: Arc<Mutex<Option<String>>>,
    pub send_limit: Arc<Mutex<RateLimiter>>,
    pub notify_limit: Arc<Mutex<RateLimiter>>,
    /// Where the key-value store lives; unused without the `storage` permission.
    pub storage_path: std::path::PathBuf,
    /// Effects one call may queue. More are refused with an error.
    pub max_effects_per_call: usize,
}

pub struct HostState {
    config: HostConfig,
    storage: Option<Storage>,
    /// The room of the call in progress.
    room: Option<String>,
    effects: Vec<Effect>,
    pub(crate) limits: StoreLimits,
    wasi: WasiCtx,
    table: ResourceTable,
}

impl HostState {
    pub(crate) fn new(config: HostConfig, limits: StoreLimits) -> Self {
        let storage = config
            .permissions
            .contains(&Permission::Storage)
            .then(|| Storage::open(&config.storage_path));
        Self {
            config,
            storage,
            room: None,
            effects: Vec::new(),
            limits,
            // Nothing is granted: no preopened folders, environment, arguments
            // or sockets. Only clocks and randomness, which Rust's standard
            // library needs and which expose nothing about the machine.
            wasi: WasiCtx::builder().build(),
            table: ResourceTable::new(),
        }
    }

    pub(crate) fn begin_call(&mut self, room: Option<String>) {
        self.room = room;
        self.effects.clear();
    }

    /// Ends a call: persists storage and hands over what the plugin queued.
    pub(crate) fn finish_call(&mut self) -> Vec<Effect> {
        self.room = None;
        if let Some(storage) = &mut self.storage
            && let Err(err) = storage.flush()
        {
            tracing::warn!(plugin = %self.config.plugin_id, "saving plugin storage failed: {err}");
        }
        std::mem::take(&mut self.effects)
    }

    fn require(&self, permission: Permission) -> Result<(), String> {
        if self.config.permissions.contains(&permission) {
            Ok(())
        } else {
            Err(format!(
                "permission denied: the plugin does not have the {permission} permission"
            ))
        }
    }

    fn queue(&mut self, effect: Effect) -> Result<(), String> {
        if self.effects.len() >= self.config.max_effects_per_call {
            return Err("too many actions in one call".into());
        }
        self.effects.push(effect);
        Ok(())
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn truncate_to_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl TypesHost for HostState {}

impl Host for HostState {
    fn log(&mut self, level: LogLevel, message: String) {
        let message = truncate_to_boundary(&message, MAX_LOG_BYTES);
        let plugin = self.config.plugin_id.as_str();
        match level {
            LogLevel::Debug => tracing::debug!(plugin, "{message}"),
            LogLevel::Info => tracing::info!(plugin, "{message}"),
            LogLevel::Warn => tracing::warn!(plugin, "{message}"),
            LogLevel::Error => tracing::error!(plugin, "{message}"),
        }
    }

    fn own_user_id(&mut self) -> Result<String, String> {
        self.require(Permission::UserId)?;
        self.config
            .user_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| "not signed in".to_owned())
    }

    fn send_message(&mut self, body: String) -> Result<(), String> {
        self.require(Permission::SendMessages)?;
        let room_id = self
            .room
            .clone()
            .ok_or_else(|| "there is no current room".to_owned())?;
        if body.trim().is_empty() {
            return Err("the message is empty".into());
        }
        if body.len() > MAX_MESSAGE_BYTES {
            return Err(format!(
                "the message is longer than {MAX_MESSAGE_BYTES} bytes"
            ));
        }
        let allowed = self
            .config
            .send_limit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(Instant::now());
        if !allowed {
            return Err("rate limited: the plugin sends too many messages".into());
        }
        self.queue(Effect::SendMessage { room_id, body })
    }

    fn notify(&mut self, title: String, body: String) -> Result<(), String> {
        self.require(Permission::Notifications)?;
        if title.len() > MAX_NOTIFICATION_TITLE_BYTES || body.len() > MAX_NOTIFICATION_BODY_BYTES {
            return Err("the notification is too long".into());
        }
        let allowed = self
            .config
            .notify_limit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(Instant::now());
        if !allowed {
            return Err("rate limited: the plugin shows too many notifications".into());
        }
        self.queue(Effect::Notify { title, body })
    }

    fn storage_get(&mut self, key: String) -> Result<Option<String>, String> {
        self.require(Permission::Storage)?;
        let storage = self.storage.as_ref().ok_or("storage is unavailable")?;
        Ok(storage.get(&key).map(str::to_owned))
    }

    fn storage_set(&mut self, key: String, value: String) -> Result<(), String> {
        self.require(Permission::Storage)?;
        let storage = self.storage.as_mut().ok_or("storage is unavailable")?;
        storage.set(&key, &value)
    }

    fn storage_delete(&mut self, key: String) -> Result<(), String> {
        self.require(Permission::Storage)?;
        let storage = self.storage.as_mut().ok_or("storage is unavailable")?;
        storage.delete(&key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_allows_a_burst_then_refills() {
        let mut limiter = RateLimiter::new(3, Duration::from_secs(10));
        let start = Instant::now();
        assert!(limiter.allow(start));
        assert!(limiter.allow(start + Duration::from_secs(1)));
        assert!(limiter.allow(start + Duration::from_secs(2)));
        assert!(!limiter.allow(start + Duration::from_secs(3)));
        // The first event leaves the window after ten seconds.
        assert!(limiter.allow(start + Duration::from_secs(10)));
        assert!(!limiter.allow(start + Duration::from_secs(10)));
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_to_boundary("abc", 10), "abc");
        assert_eq!(truncate_to_boundary("aé", 2), "a");
        assert_eq!(truncate_to_boundary("aé", 3), "aé");
    }
}
