//! The state behind one plugin instance and the host functions it can call.
//!
//! Every function checks the permission before doing anything. A denied call
//! returns an error string to the plugin instead of trapping, so a plugin that
//! probes for a feature keeps running.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wasmtime::StoreLimits;
use wasmtime::component::ResourceTable;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::api::{CallDevice, CallInfo, Effect, PlayerCommand, WatchToast, WatchVideo, WatchView};
use crate::bindings::diddy::plugin::host::{Host, LogLevel};
use crate::bindings::diddy::plugin::types::{self as wit, Host as TypesHost};
use crate::manifest::Permission;
use crate::storage::Storage;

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
/// Longest text the call view shows (an error, a toast).
const MAX_VIEW_TEXT_BYTES: usize = 512;
const MAX_VIEW_ID_BYTES: usize = 256;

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
    /// The user's call, if any: who a call message may go to.
    pub call: Arc<Mutex<Option<CallInfo>>>,
    /// The manifest's `call-events`.
    pub call_events: Vec<String>,
    /// The manifest's `hosts`.
    pub hosts: Vec<String>,
    pub call_limit: Arc<Mutex<RateLimiter>>,
    pub http_limit: Arc<Mutex<RateLimiter>>,
    /// Ids of `http-get` requests, unique per plugin across restarts.
    pub next_request: Arc<AtomicU64>,
}

fn allowed(limit: &Mutex<RateLimiter>) -> bool {
    limit
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .allow(Instant::now())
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

/// Whether the player can take `command`: a real video id, finite times and
/// rates in range, short texts.
pub fn check_player_command(command: &PlayerCommand) -> Result<(), String> {
    let finite_seconds = |seconds: f64| seconds.is_finite() && (0.0..=86_400.0).contains(&seconds);
    let ok = match command {
        PlayerCommand::Load { video_id, start } => {
            video_id.len() == 11
                && video_id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && finite_seconds(*start)
        }
        PlayerCommand::SeekTo(seconds) => finite_seconds(*seconds),
        PlayerCommand::SetRate(rate) => rate.is_finite() && (0.25..=2.0).contains(rate),
        PlayerCommand::SetVolume(volume) => *volume <= 100,
        PlayerCommand::SetQuality(quality) => {
            !quality.is_empty()
                && quality.len() <= 32
                && quality.chars().all(|c| c.is_ascii_alphanumeric())
        }
        PlayerCommand::ShowError(text) => {
            text.len() <= MAX_VIEW_TEXT_BYTES && !text.chars().any(char::is_control)
        }
        PlayerCommand::Unload
        | PlayerCommand::Listen
        | PlayerCommand::Play
        | PlayerCommand::Pause
        | PlayerCommand::Mute
        | PlayerCommand::Unmute
        | PlayerCommand::ClearError => true,
    };
    if ok {
        Ok(())
    } else {
        Err("the player cannot do that".into())
    }
}

/// Whether the call view can show `view`: short texts without control
/// characters, a real video id.
pub fn check_view(view: &WatchView) -> Result<(), String> {
    let text = |text: &str, max: usize| text.len() <= max && !text.chars().any(char::is_control);
    let video_ok = view.video.as_ref().is_none_or(|video| {
        text(&video.session, MAX_VIEW_ID_BYTES)
            && text(&video.changed_by, MAX_VIEW_ID_BYTES)
            && check_player_command(&PlayerCommand::Load {
                video_id: video.video_id.clone(),
                start: 0.0,
            })
            .is_ok()
    });
    let texts_ok = view
        .toast
        .as_ref()
        .is_none_or(|toast| text(&toast.text, MAX_VIEW_TEXT_BYTES))
        && view
            .error
            .as_deref()
            .is_none_or(|error| text(error, MAX_VIEW_TEXT_BYTES))
        && view
            .quality
            .as_deref()
            .is_none_or(|quality| text(quality, 32));
    if video_ok && texts_ok {
        Ok(())
    } else {
        Err("the view has an invalid field".into())
    }
}

fn player_command(command: wit::PlayerCommand) -> PlayerCommand {
    match command {
        wit::PlayerCommand::Load(load) => PlayerCommand::Load {
            video_id: load.video_id,
            start: load.start,
        },
        wit::PlayerCommand::Unload => PlayerCommand::Unload,
        wit::PlayerCommand::Listen => PlayerCommand::Listen,
        wit::PlayerCommand::Play => PlayerCommand::Play,
        wit::PlayerCommand::Pause => PlayerCommand::Pause,
        wit::PlayerCommand::SeekTo(seconds) => PlayerCommand::SeekTo(seconds),
        wit::PlayerCommand::SetRate(rate) => PlayerCommand::SetRate(rate),
        wit::PlayerCommand::SetVolume(volume) => PlayerCommand::SetVolume(volume),
        wit::PlayerCommand::Mute => PlayerCommand::Mute,
        wit::PlayerCommand::Unmute => PlayerCommand::Unmute,
        wit::PlayerCommand::SetQuality(quality) => PlayerCommand::SetQuality(quality),
        wit::PlayerCommand::ShowError(text) => PlayerCommand::ShowError(text),
        wit::PlayerCommand::ClearError => PlayerCommand::ClearError,
    }
}

fn watch_view(view: wit::WatchView) -> WatchView {
    WatchView {
        video: view.video.map(|video| WatchVideo {
            session: video.session,
            video_id: video.video_id,
            changed_by: video.changed_by,
        }),
        closed: view.closed,
        toast: view.toast.map(|toast| WatchToast {
            id: toast.id,
            text: toast.text,
        }),
        error: view.error,
        quality: view.quality,
    }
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

    fn send_call_message(
        &mut self,
        event_type: String,
        content: String,
        to: Vec<wit::CallDevice>,
    ) -> Result<(), String> {
        self.require(Permission::Call)?;
        if !self.config.call_events.contains(&event_type) {
            return Err(format!(
                "{event_type} is not one of the plugin's call events"
            ));
        }
        check_call_content(&content)?;
        let to: Vec<CallDevice> = to
            .into_iter()
            .map(|device| CallDevice {
                user_id: device.user_id,
                device_id: device.device_id,
            })
            .collect();
        check_recipients(
            self.config
                .call
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref(),
            &to,
        )?;
        if !allowed(&self.config.call_limit) {
            return Err("rate limited: the plugin sends too many call messages".into());
        }
        self.queue(Effect::SendCallMessage {
            event_type,
            content,
            to,
        })
    }

    fn set_ticks(&mut self, interval_ms: Option<u32>) -> Result<(), String> {
        self.require(Permission::Call)?;
        if interval_ms.is_some_and(|ms| ms < MIN_TICK_MS) {
            return Err(format!("ticks come at most every {MIN_TICK_MS} ms"));
        }
        self.queue(Effect::SetTicks(interval_ms))
    }

    fn http_get(&mut self, url: String) -> Result<u64, String> {
        self.require(Permission::Network)?;
        check_url(&url, &self.config.hosts)?;
        if !allowed(&self.config.http_limit) {
            return Err("rate limited: the plugin fetches too often".into());
        }
        let id = self.config.next_request.fetch_add(1, Ordering::Relaxed);
        self.queue(Effect::HttpGet { id, url })?;
        Ok(id)
    }

    fn player(&mut self, command: wit::PlayerCommand) -> Result<(), String> {
        self.require(Permission::WatchTogether)?;
        let command = player_command(command);
        check_player_command(&command)?;
        self.queue(Effect::Player(command))
    }

    fn set_watch_view(&mut self, view: wit::WatchView) -> Result<(), String> {
        self.require(Permission::WatchTogether)?;
        let view = watch_view(view);
        check_view(&view)?;
        self.queue(Effect::SetWatchView(view))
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
    fn the_player_only_takes_sane_commands() {
        let load = |video_id: &str, start: f64| PlayerCommand::Load {
            video_id: video_id.into(),
            start,
        };
        assert!(check_player_command(&load("dQw4w9WgXcQ", 42.0)).is_ok());
        assert!(check_player_command(&load("short", 0.0)).is_err());
        assert!(check_player_command(&load("dQw4w9WgXc/", 0.0)).is_err());
        assert!(check_player_command(&load("dQw4w9WgXcQ", f64::NAN)).is_err());
        assert!(check_player_command(&PlayerCommand::SeekTo(-1.0)).is_err());
        assert!(check_player_command(&PlayerCommand::SetRate(3.0)).is_err());
        assert!(check_player_command(&PlayerCommand::SetRate(1.5)).is_ok());
        assert!(check_player_command(&PlayerCommand::SetVolume(101)).is_err());
        assert!(check_player_command(&PlayerCommand::SetQuality("hd720".into())).is_ok());
        assert!(check_player_command(&PlayerCommand::SetQuality("<b>".into())).is_err());
        assert!(check_player_command(&PlayerCommand::ShowError("a\nb".into())).is_err());
    }

    #[test]
    fn the_view_has_short_clean_texts() {
        let mut view = WatchView {
            video: Some(WatchVideo {
                session: "s1".into(),
                video_id: "dQw4w9WgXcQ".into(),
                changed_by: "@al:x".into(),
            }),
            ..WatchView::default()
        };
        assert!(check_view(&view).is_ok());
        view.error = Some("x".repeat(MAX_VIEW_TEXT_BYTES + 1));
        assert!(check_view(&view).is_err());
        view.error = None;
        view.video.as_mut().unwrap().video_id = "nope".into();
        assert!(check_view(&view).is_err());
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_to_boundary("abc", 10), "abc");
        assert_eq!(truncate_to_boundary("aé", 2), "a");
        assert_eq!(truncate_to_boundary("aé", 3), "aé");
    }
}
