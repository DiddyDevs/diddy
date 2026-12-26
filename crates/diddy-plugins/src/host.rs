#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! The state behind one plugin instance and the host functions it can call.
//!
//! Every function checks the permission before doing anything. A denied call
//! returns an error string to the plugin instead of trapping, so a plugin that
//! probes for a feature keeps running.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use web_time::{Duration, Instant};
#[cfg(not(target_family = "wasm"))]
use web_time::{SystemTime, UNIX_EPOCH};

#[cfg(not(target_family = "wasm"))]
use wasmtime::StoreLimits;
#[cfg(not(target_family = "wasm"))]
use wasmtime::component::ResourceTable;
#[cfg(not(target_family = "wasm"))]
use wasmtime_wasi::{HostWallClock, WasiCtx, WasiCtxView, WasiView};

use crate::api::{CallDevice, CallInfo, CallPeople, Effect};
#[cfg(not(target_family = "wasm"))]
use crate::bindings::diddy::plugin::host::{Host, LogLevel};
#[cfg(not(target_family = "wasm"))]
use crate::bindings::diddy::plugin::types::{self as wit, Host as TypesHost};
use crate::call_view::{
    ButtonPress, CallButton, CallDialog, CallPanel, CallToast, CallView, ChoiceControl,
    PanelAction, PanelControl, PanelError, PanelLink, VolumeControl, check_call_view,
};
use crate::manifest::Permission;
use crate::settings::SettingValue;
use crate::storage::Storage;
#[cfg(target_family = "wasm")]
mod wit {
    pub use crate::{CallDevice, SettingValue, call_view::CallView};
}
#[cfg(target_family = "wasm")]
fn call_view(view: CallView) -> CallView {
    view
}

/// Longest log line, in bytes, that reaches the application log.
const MAX_LOG_BYTES: usize = 1024;
/// Longest message body a plugin may send, in bytes. Matrix events are limited
/// to 64 KiB in total.
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024;
const MAX_NOTIFICATION_TITLE_BYTES: usize = 128;
const MAX_NOTIFICATION_BODY_BYTES: usize = 1024;
/// Largest `content` of a call message. Matrix caps a whole to-device request
/// at 64 KiB, and it carries one copy per device.
pub const MAX_CALL_MESSAGE_BYTES: usize = 16 * 1024;
const MAX_URL_BYTES: usize = 2048;
const MIN_TICK_MS: u32 = 100;
/// Longest display name a plugin gets, in characters.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;
/// Largest document of a plugin's page.
pub const MAX_PAGE_BYTES: usize = 512 * 1024;
/// Largest text a plugin posts to its page.
pub const MAX_PAGE_MESSAGE_BYTES: usize = 64 * 1024;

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

/// The time as plugins and their rate limits see it: the machine's, plus what a test has
/// put forward, so that it need not wait for a plugin's timers.
#[derive(Clone, Debug, Default)]
pub struct Clock {
    ahead_ms: Arc<AtomicU64>,
}

impl Clock {
    pub(crate) fn advance(&self, by: Duration) {
        let by = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.ahead_ms.fetch_add(by, Ordering::Relaxed);
    }

    fn ahead(&self) -> Duration {
        Duration::from_millis(self.ahead_ms.load(Ordering::Relaxed))
    }

    fn instant(&self) -> Instant {
        Instant::now() + self.ahead()
    }
}

#[cfg(not(target_family = "wasm"))]
impl HostWallClock for Clock {
    fn resolution(&self) -> Duration {
        Duration::from_micros(1)
    }

    fn now(&self) -> Duration {
        let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH);
        since_epoch.unwrap_or_default() + self.ahead()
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
    /// The user's call, if any: who a call message may go to.
    pub call: Arc<Mutex<Option<CallInfo>>>,
    /// What the application knows about the people of the call.
    pub people: Arc<Mutex<CallPeople>>,
    /// The manifest's `call-events`.
    pub call_events: Vec<String>,
    /// The manifest's `hosts`.
    pub hosts: Vec<String>,
    pub call_limit: Arc<Mutex<RateLimiter>>,
    pub http_limit: Arc<Mutex<RateLimiter>>,
    /// Ids of `http-get` requests, unique per plugin across restarts.
    pub next_request: Arc<AtomicU64>,
    /// The plugin's settings with their values, kept current by the manager.
    pub settings: Arc<Mutex<Vec<(String, SettingValue)>>>,
    pub clock: Clock,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn allowed(limit: &Mutex<RateLimiter>, clock: &Clock) -> bool {
    lock(limit).allow(clock.instant())
}

/// Whether `content` is a JSON object that fits in a call message.
pub fn check_call_content(content: &str) -> Result<(), String> {
    if content.len() > MAX_CALL_MESSAGE_BYTES {
        return Err(format!(
            "the message is longer than {MAX_CALL_MESSAGE_BYTES} bytes"
        ));
    }
    match serde_json::from_str::<serde_json::Value>(content) {
        Ok(serde_json::Value::Object(_)) => Ok(()),
        _ => Err("the content must be a JSON object".into()),
    }
}

/// Whether every recipient is in the call. An empty list is refused too: it
/// would send nothing and hide a mistake.
pub fn check_recipients(call: Option<&CallInfo>, to: &[CallDevice]) -> Result<(), String> {
    let call = call.ok_or("there is no call")?;
    if to.is_empty() {
        return Err("no recipients".into());
    }
    match to.iter().find(|device| !call.devices.contains(device)) {
        Some(device) => Err(format!(
            "{} {} is not in the call",
            device.user_id, device.device_id
        )),
        None => Ok(()),
    }
}

/// `name` as a plugin gets it: without control characters and line breaks, at most
/// [`MAX_DISPLAY_NAME_CHARS`] long. `None` when nothing is left.
pub fn clean_display_name(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
        .collect();
    let short: String = name.trim().chars().take(MAX_DISPLAY_NAME_CHARS).collect();
    let short = short.trim_end();
    (!short.is_empty()).then(|| short.to_owned())
}

/// The name of `user_id` for a plugin: only for people in the call.
pub fn call_display_name(
    call: Option<&CallInfo>,
    people: &CallPeople,
    user_id: &str,
) -> Option<String> {
    call?.devices.iter().find(|d| d.user_id == user_id)?;
    clean_display_name(people.names.get(user_id)?)
}

/// The devices of the call, without the own one, that a message can reach encrypted.
pub fn encrypted_devices(call: &CallInfo, people: &CallPeople) -> Vec<CallDevice> {
    call.devices
        .iter()
        .filter(|d| (d.user_id != call.own_user_id) || (d.device_id != call.own_device_id))
        .filter(|d| people.encrypted.contains(d))
        .cloned()
        .collect()
}

/// Whether every recipient can be reached encrypted (see [`encrypted_devices`]).
pub fn check_encrypted_recipients(
    reachable: &[CallDevice],
    to: &[CallDevice],
) -> Result<(), String> {
    match to.iter().find(|device| !reachable.contains(device)) {
        Some(device) => Err(format!(
            "{} {} cannot be reached encrypted",
            device.user_id, device.device_id
        )),
        None => Ok(()),
    }
}

/// Whether `url` is an `https://` address on one of `hosts`, on the default
/// port and without user info. Strict on purpose: anything a URL parser could
/// read as another host (a backslash, `@`, a port, percent escapes in the
/// host) is refused rather than interpreted.
pub fn check_url(url: &str, hosts: &[String]) -> Result<(), String> {
    if url.len() > MAX_URL_BYTES {
        return Err("the address is too long".into());
    }
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err("the address contains characters that are not allowed".into());
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or("only https:// addresses are allowed")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    if hosts.iter().any(|allowed| allowed == host) {
        Ok(())
    } else {
        Err(format!("{host} is not one of the plugin's hosts"))
    }
}

/// Whether `html` can be the plugin's page: not empty, not too large.
pub fn check_page(html: &str) -> Result<(), String> {
    if html.trim().is_empty() {
        return Err("the page is empty".into());
    }
    if html.len() > MAX_PAGE_BYTES {
        return Err(format!("the page is larger than {MAX_PAGE_BYTES} bytes"));
    }
    Ok(())
}

/// Whether `message` can go to the page.
pub fn check_page_message(message: &str) -> Result<(), String> {
    if message.len() > MAX_PAGE_MESSAGE_BYTES {
        return Err(format!(
            "the message is longer than {MAX_PAGE_MESSAGE_BYTES} bytes"
        ));
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
fn call_view(view: wit::CallView) -> CallView {
    let link = |link: wit::PanelLink| PanelLink {
        label: link.label,
        url: link.url,
    };
    CallView {
        button: view.button.map(|button| CallButton {
            icon: button.icon,
            label: button.label,
            lit: button.lit,
            press: match button.press {
                wit::ButtonPress::Action(id) => ButtonPress::Action(id),
                wit::ButtonPress::Dialog(dialog) => ButtonPress::Dialog(CallDialog {
                    id: dialog.id,
                    title: dialog.title,
                    description: dialog.description,
                    placeholder: dialog.placeholder,
                    submit: dialog.submit,
                }),
            },
        }),
        panel: view.panel.map(|panel| CallPanel {
            icon: panel.icon,
            title: panel.title,
            page: panel.page,
            browser_text: panel.browser_text,
            browser_button: panel.browser_button,
            actions: panel
                .actions
                .into_iter()
                .map(|action| match action {
                    wit::PanelAction::Button(button) => PanelAction::Button {
                        id: button.id,
                        label: button.label,
                        danger: button.danger,
                    },
                    wit::PanelAction::Link(target) => PanelAction::Link(link(target)),
                })
                .collect(),
            error: panel.error.map(|error| PanelError {
                text: error.text,
                link: error.link.map(link),
            }),
            controls: panel
                .controls
                .into_iter()
                .map(|control| match control {
                    wit::PanelControl::Volume(volume) => PanelControl::Volume(VolumeControl {
                        setting: volume.setting,
                        mute_setting: volume.mute_setting,
                        tooltip: volume.tooltip,
                        mute_tooltip: volume.mute_tooltip,
                        unmute_tooltip: volume.unmute_tooltip,
                    }),
                    wit::PanelControl::Choice(choice) => PanelControl::Choice(ChoiceControl {
                        setting: choice.setting,
                        caption: choice.caption,
                        tooltip: choice.tooltip,
                    }),
                    wit::PanelControl::Text(text) => PanelControl::Text(text),
                })
                .collect(),
            hint: panel.hint,
        }),
        toast: view.toast.map(|toast| CallToast {
            id: toast.id,
            text: toast.text,
        }),
    }
}

pub struct HostState {
    config: HostConfig,
    storage: Option<Storage>,
    /// The room of the call in progress.
    room: Option<String>,
    effects: Vec<Effect>,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) limits: StoreLimits,
    #[cfg(not(target_family = "wasm"))]
    wasi: WasiCtx,
    #[cfg(not(target_family = "wasm"))]
    table: ResourceTable,
}

impl HostState {
    pub(crate) fn new(
        config: HostConfig,
        #[cfg(not(target_family = "wasm"))] limits: StoreLimits,
    ) -> Self {
        let storage = config
            .permissions
            .contains(&Permission::Storage)
            .then(|| Storage::open(&config.storage_path));
        #[cfg(not(target_family = "wasm"))]
        let wasi = WasiCtx::builder().wall_clock(config.clock.clone()).build();
        Self {
            config,
            storage,
            room: None,
            effects: Vec::new(),
            #[cfg(not(target_family = "wasm"))]
            limits,
            // Nothing is granted: no preopened folders, environment, arguments
            // or sockets. Only clocks and randomness, which Rust's standard
            // library needs and which expose nothing about the machine.
            #[cfg(not(target_family = "wasm"))]
            wasi,
            #[cfg(not(target_family = "wasm"))]
            table: ResourceTable::new(),
        }
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn browser_settings(&self) -> Vec<(String, SettingValue)> {
        lock(&self.config.settings).clone()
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

    fn call_info(&self) -> Option<CallInfo> {
        lock(&self.config.call).clone()
    }

    /// The checks every call message passes, whichever way it goes out: the permission, a
    /// listed event type, a small JSON object and recipients that are in the call.
    fn check_call_send(
        &self,
        event_type: &str,
        content: &str,
        to: Vec<wit::CallDevice>,
    ) -> Result<Vec<CallDevice>, String> {
        self.require(Permission::Call)?;
        if !self.config.call_events.iter().any(|t| t == event_type) {
            return Err(format!(
                "{event_type} is not one of the plugin's call events"
            ));
        }
        check_call_content(content)?;
        let to: Vec<CallDevice> = to
            .into_iter()
            .map(|device| CallDevice {
                user_id: device.user_id,
                device_id: device.device_id,
            })
            .collect();
        check_recipients(self.call_info().as_ref(), &to)?;
        Ok(to)
    }

    /// Takes one call message out of the budget both ways of sending share.
    fn take_call_budget(&self) -> Result<(), String> {
        if allowed(&self.config.call_limit, &self.config.clock) {
            Ok(())
        } else {
            Err("rate limited: the plugin sends too many call messages".into())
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

#[cfg(not(target_family = "wasm"))]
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

#[cfg(not(target_family = "wasm"))]
impl TypesHost for HostState {}

#[cfg(not(target_family = "wasm"))]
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

    fn settings(&mut self) -> Vec<(String, wit::SettingValue)> {
        self.config
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(id, value)| {
                let value = match value {
                    SettingValue::Toggle(on) => wit::SettingValue::Toggle(*on),
                    SettingValue::Choice(choice) => wit::SettingValue::Choice(choice.clone()),
                    SettingValue::Number(number) => wit::SettingValue::Number(*number),
                };
                (id.clone(), value)
            })
            .collect()
    }

    fn own_user_id(&mut self) -> Result<String, String> {
        Self::own_user_id(self)
    }

    fn send_message(&mut self, body: String) -> Result<(), String> {
        Self::send_message(self, body)
    }

    fn notify(&mut self, title: String, body: String) -> Result<(), String> {
        Self::notify(self, title, body)
    }

    fn storage_get(&mut self, key: String) -> Result<Option<String>, String> {
        Self::storage_get(self, key)
    }

    fn storage_set(&mut self, key: String, value: String) -> Result<(), String> {
        Self::storage_set(self, key, value)
    }

    fn storage_delete(&mut self, key: String) -> Result<(), String> {
        Self::storage_delete(self, key)
    }

    fn send_call_message(
        &mut self,
        event_type: String,
        content: String,
        to: Vec<wit::CallDevice>,
    ) -> Result<(), String> {
        HostState::send_call_message(self, event_type, content, to)
    }

    fn send_encrypted_call_message(
        &mut self,
        event_type: String,
        content: String,
        to: Vec<wit::CallDevice>,
    ) -> Result<(), String> {
        HostState::send_encrypted_call_message(self, event_type, content, to)
    }

    fn display_name(&mut self, user_id: String) -> Result<Option<String>, String> {
        HostState::display_name(self, user_id)
    }

    fn encrypted_devices(&mut self) -> Result<Vec<wit::CallDevice>, String> {
        HostState::encrypted_devices(self)
    }

    fn language(&mut self) -> String {
        HostState::language(self)
    }

    fn set_ticks(&mut self, interval_ms: Option<u32>) -> Result<(), String> {
        HostState::set_ticks(self, interval_ms)
    }

    fn http_get(&mut self, url: String) -> Result<u64, String> {
        HostState::http_get(self, url)
    }

    fn set_page(&mut self, html: String) -> Result<(), String> {
        HostState::set_page(self, html)
    }

    fn page_post(&mut self, message: String) -> Result<(), String> {
        HostState::page_post(self, message)
    }

    fn set_call_view(&mut self, view: wit::CallView) -> Result<(), String> {
        HostState::set_call_view(self, view)
    }
}

impl HostState {
    pub(crate) fn own_user_id(&mut self) -> Result<String, String> {
        self.require(Permission::UserId)?;
        self.config
            .user_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| "not signed in".to_owned())
    }

    pub(crate) fn send_message(&mut self, body: String) -> Result<(), String> {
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
            .allow(self.config.clock.instant());
        if !allowed {
            return Err("rate limited: the plugin sends too many messages".into());
        }
        self.queue(Effect::SendMessage { room_id, body })
    }

    pub(crate) fn notify(&mut self, title: String, body: String) -> Result<(), String> {
        self.require(Permission::Notifications)?;
        if title.len() > MAX_NOTIFICATION_TITLE_BYTES || body.len() > MAX_NOTIFICATION_BODY_BYTES {
            return Err("the notification is too long".into());
        }
        let allowed = self
            .config
            .notify_limit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(self.config.clock.instant());
        if !allowed {
            return Err("rate limited: the plugin shows too many notifications".into());
        }
        self.queue(Effect::Notify { title, body })
    }

    pub(crate) fn storage_get(&mut self, key: String) -> Result<Option<String>, String> {
        self.require(Permission::Storage)?;
        let storage = self.storage.as_ref().ok_or("storage is unavailable")?;
        Ok(storage.get(&key).map(str::to_owned))
    }

    pub(crate) fn storage_set(&mut self, key: String, value: String) -> Result<(), String> {
        self.require(Permission::Storage)?;
        let storage = self.storage.as_mut().ok_or("storage is unavailable")?;
        storage.set(&key, &value)
    }

    pub(crate) fn storage_delete(&mut self, key: String) -> Result<(), String> {
        self.require(Permission::Storage)?;
        let storage = self.storage.as_mut().ok_or("storage is unavailable")?;
        storage.delete(&key);
        Ok(())
    }

    pub(crate) fn send_call_message(
        &mut self,
        event_type: String,
        content: String,
        to: Vec<wit::CallDevice>,
    ) -> Result<(), String> {
        let to = self.check_call_send(&event_type, &content, to)?;
        self.take_call_budget()?;
        self.queue(Effect::SendCallMessage {
            event_type,
            content,
            to,
        })
    }

    pub(crate) fn send_encrypted_call_message(
        &mut self,
        event_type: String,
        content: String,
        to: Vec<wit::CallDevice>,
    ) -> Result<(), String> {
        let to = self.check_call_send(&event_type, &content, to)?;
        let call = self.call_info().ok_or("there is no call")?;
        let reachable = encrypted_devices(&call, &lock(&self.config.people));
        check_encrypted_recipients(&reachable, &to)?;
        self.take_call_budget()?;
        self.queue(Effect::SendEncryptedCallMessage {
            event_type,
            content,
            to,
        })
    }

    pub(crate) fn display_name(&mut self, user_id: String) -> Result<Option<String>, String> {
        self.require(Permission::Call)?;
        let call = self.call_info();
        Ok(call_display_name(
            call.as_ref(),
            &lock(&self.config.people),
            &user_id,
        ))
    }

    pub(crate) fn encrypted_devices(&mut self) -> Result<Vec<wit::CallDevice>, String> {
        self.require(Permission::Call)?;
        let call = self.call_info().ok_or("there is no call")?;
        let devices = encrypted_devices(&call, &lock(&self.config.people));
        Ok(devices
            .into_iter()
            .map(|device| wit::CallDevice {
                user_id: device.user_id,
                device_id: device.device_id,
            })
            .collect())
    }

    pub(crate) fn language(&mut self) -> String {
        diddy_i18n::active_language()
    }

    pub(crate) fn set_ticks(&mut self, interval_ms: Option<u32>) -> Result<(), String> {
        self.require(Permission::Call)?;
        if interval_ms.is_some_and(|ms| ms < MIN_TICK_MS) {
            return Err(format!("ticks come at most every {MIN_TICK_MS} ms"));
        }
        self.queue(Effect::SetTicks(interval_ms))
    }

    pub(crate) fn http_get(&mut self, url: String) -> Result<u64, String> {
        self.require(Permission::Network)?;
        check_url(&url, &self.config.hosts)?;
        if !allowed(&self.config.http_limit, &self.config.clock) {
            return Err("rate limited: the plugin fetches too often".into());
        }
        let id = self.config.next_request.fetch_add(1, Ordering::Relaxed);
        self.queue(Effect::HttpGet { id, url })?;
        Ok(id)
    }

    pub(crate) fn set_page(&mut self, html: String) -> Result<(), String> {
        self.require(Permission::Page)?;
        check_page(&html)?;
        self.queue(Effect::SetPage(html))
    }

    pub(crate) fn page_post(&mut self, message: String) -> Result<(), String> {
        self.require(Permission::Page)?;
        check_page_message(&message)?;
        self.queue(Effect::PagePost(message))
    }

    pub(crate) fn set_call_view(&mut self, view: wit::CallView) -> Result<(), String> {
        self.require(Permission::Page)?;
        let view = call_view(view);
        {
            let settings = self
                .config
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            check_call_view(&view, &settings)?;
        }
        self.queue(Effect::SetCallView(Box::new(view)))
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

    fn device(user: &str, device: &str) -> CallDevice {
        CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        }
    }

    #[test]
    fn call_messages_go_only_to_devices_in_the_call() {
        let call = CallInfo {
            room_id: "!r:x".into(),
            own_user_id: "@me:x".into(),
            own_device_id: "ME".into(),
            devices: vec![device("@me:x", "ME"), device("@al:x", "AL")],
        };
        assert!(check_recipients(Some(&call), &[device("@al:x", "AL")]).is_ok());
        assert!(check_recipients(Some(&call), &[device("@al:x", "OTHER")]).is_err());
        assert!(check_recipients(Some(&call), &[]).is_err());
        assert!(check_recipients(None, &[device("@al:x", "AL")]).is_err());
    }

    fn call() -> CallInfo {
        CallInfo {
            room_id: "!r:x".into(),
            own_user_id: "@me:x".into(),
            own_device_id: "ME".into(),
            devices: vec![
                device("@me:x", "ME"),
                device("@me:x", "PHONE"),
                device("@al:x", "AL"),
            ],
        }
    }

    fn people() -> CallPeople {
        CallPeople {
            names: [("@al:x", "Alice"), ("@gone:x", "Gone")]
                .map(|(id, name)| (id.to_owned(), name.to_owned()))
                .into(),
            encrypted: [
                device("@me:x", "ME"),
                device("@me:x", "PHONE"),
                device("@al:x", "OLD"),
                device("@gone:x", "G"),
            ]
            .into(),
        }
    }

    #[test]
    fn display_names_are_bounded_and_without_control_characters() {
        assert_eq!(
            clean_display_name(" Al\u{0}i\nce\u{2028} ").as_deref(),
            Some("Alice")
        );
        assert_eq!(clean_display_name("\t\u{7}"), None);
        // Joiners of scripts and emoji are not control characters.
        let family = "\u{1F468}\u{200D}\u{1F469}";
        assert_eq!(clean_display_name(family).as_deref(), Some(family));
        let long = "é".repeat(MAX_DISPLAY_NAME_CHARS + 5);
        assert_eq!(
            clean_display_name(&long).map(|n| n.chars().count()),
            Some(MAX_DISPLAY_NAME_CHARS)
        );
    }

    #[test]
    fn names_are_only_given_for_people_in_the_call() {
        let (call, people) = (call(), people());
        let name = |user| call_display_name(Some(&call), &people, user);
        assert_eq!(name("@al:x").as_deref(), Some("Alice"));
        assert_eq!(name("@gone:x"), None);
        assert_eq!(name("@me:x"), None, "in the call, the name not known");
        assert_eq!(call_display_name(None, &people, "@al:x"), None);
    }

    #[test]
    fn only_other_devices_in_the_call_with_keys_are_reachable_encrypted() {
        // Not the own device, not one that left and not one whose keys are unknown.
        let reachable = encrypted_devices(&call(), &people());
        assert_eq!(reachable, [device("@me:x", "PHONE")]);
        assert!(check_encrypted_recipients(&reachable, &reachable).is_ok());
        assert!(
            check_encrypted_recipients(&reachable, &[device("@al:x", "AL")])
                .is_err_and(|e| e.contains("cannot be reached encrypted"))
        );
    }

    #[test]
    fn call_message_content_is_a_small_json_object() {
        assert!(check_call_content(r#"{"v":1}"#).is_ok());
        assert!(check_call_content("[1]").is_err());
        assert!(check_call_content("not json").is_err());
        let big = format!(r#"{{"a":"{}"}}"#, "x".repeat(MAX_CALL_MESSAGE_BYTES));
        assert!(check_call_content(&big).is_err());
    }

    #[test]
    fn urls_must_be_https_on_a_listed_host() {
        let hosts = vec!["sponsor.ajay.app".to_owned()];
        for good in [
            "https://sponsor.ajay.app/api/skipSegments/abcd?categories=%5B%5D",
            "https://sponsor.ajay.app",
            "https://sponsor.ajay.app?x=1",
        ] {
            assert!(check_url(good, &hosts).is_ok(), "{good}");
        }
        for bad in [
            "http://sponsor.ajay.app/",
            "https://evil.example/",
            "https://sponsor.ajay.app.evil.example/",
            "https://sponsor.ajay.app@evil.example/",
            "https://user@sponsor.ajay.app/",
            "https://sponsor.ajay.app:8443/",
            "https://sponsor.ajay.app\\@evil.example/",
            "https://sponsor%2eajay.app/",
            "https://sponsor.ajay.app/ x",
            "file:///etc/passwd",
        ] {
            assert!(check_url(bad, &hosts).is_err(), "{bad}");
        }
        let long = format!("https://sponsor.ajay.app/{}", "a".repeat(MAX_URL_BYTES));
        assert!(check_url(&long, &hosts).is_err());
    }

    #[test]
    fn pages_and_their_messages_are_bounded() {
        assert!(check_page("<!doctype html><p>hi</p>").is_ok());
        assert!(check_page("  ").is_err());
        assert!(check_page(&"x".repeat(MAX_PAGE_BYTES + 1)).is_err());
        assert!(check_page_message("").is_ok());
        assert!(check_page_message(r#"{"cmd":"unload"}"#).is_ok());
        assert!(check_page_message(&"x".repeat(MAX_PAGE_MESSAGE_BYTES + 1)).is_err());
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_to_boundary("abc", 10), "abc");
        assert_eq!(truncate_to_boundary("aé", 2), "a");
        assert_eq!(truncate_to_boundary("aé", 3), "aé");
    }
}
