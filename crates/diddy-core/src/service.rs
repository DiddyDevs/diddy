use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, bail};
use matrix_sdk::ruma::{
    UserId,
    events::{AnyGlobalAccountDataEventContent, presence::PresenceEvent},
    serde::Raw,
};
use matrix_sdk::{Client, SessionChange};
use matrix_sdk_ui::sync_service::{self, SyncService};
use tokio::runtime::Runtime;
use tokio::sync::{Mutex, broadcast::error::RecvError};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::encryption;
use crate::encryption_service::EncryptionRuntime;
use crate::events::{CoreEvent, RoomSummary, SessionState, SyncState, UserPresence};
use crate::notifications::Notifications;
use crate::paths::AppPaths;
use crate::presence::{Presence, PresenceSettings};
use crate::room_notifications::NotificationRules;
use crate::room_state;
use crate::session::{self, StoredSession};
use crate::update::{self, UpdateAsset, UpdateOutcome};

mod register;
pub use register::{
    RegistrationAction, RegistrationCommand, RegistrationPolicy, RegistrationProgress,
    RegistrationRequest, RegistrationStep, RegistrationVerification,
    normalize_registration_username,
};

mod members;
mod membership;
mod message_actions;
mod timelines;
pub use timelines::PAGINATION_BATCH;

#[derive(Clone, Debug)]
pub struct LoginRequest {
    /// Server name (`matrix.org`) or URL (`https://matrix.org`).
    pub homeserver: String,
    /// Localpart or full Matrix ID.
    pub username: String,
    pub password: String,
}

/// Owns the Tokio runtime and the logged-in session. Cheap to clone.
///
/// Every command starts immediately on the core's runtime and returns a
/// future that only awaits the result, so callers on any executor (GPUI)
/// can await it without touching Tokio.
#[derive(Clone)]
pub struct Core {
    inner: Arc<Inner>,
}

struct Inner {
    /// `None` only while dropping.
    runtime: Option<Runtime>,
    paths: AppPaths,
    events: async_channel::Sender<CoreEvent>,
    active: Mutex<Option<Active>>,
    encryption: EncryptionRuntime,
    notifications: Arc<Notifications>,
    registration: Mutex<Option<register::PendingRegistration>>,
    presence: Mutex<PresenceSettings>,
    idle: AtomicBool,
    is_dnd: AtomicBool,
    timelines: timelines::Timelines,
    threads: message_actions::Threads,
    /// Privacy settings; see [`Core::set_privacy`].
    send_typing: AtomicBool,
    public_receipts: AtomicBool,
    calls: crate::call::Calls,
    members: members::MemberWatch,
    notification_rules: NotificationRules,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The last `Core` may be dropped inside one of the runtime's own tasks,
        // where a blocking shutdown would panic.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

struct Active {
    client: Client,
    stored: StoredSession,
    sync: Arc<SyncService>,
    tasks: Vec<JoinHandle<()>>,
}

pub type CoreFuture<T> = std::pin::Pin<Box<dyn Future<Output = Result<T>> + Send + 'static>>;

impl Core {
    /// The receiver must be drained by the UI for as long as the app runs.
    pub fn new(paths: AppPaths) -> Result<(Self, async_channel::Receiver<CoreEvent>)> {
        crate::call::install_tls_provider();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .thread_name("diddy-core")
            .enable_all()
            .build()
            .context("failed to start the Tokio runtime")?;
        let (events, receiver) = async_channel::unbounded();
        runtime.spawn(update::watch(events.clone()));
        let core = Self {
            inner: Arc::new(Inner {
                runtime: Some(runtime),
                paths,
                events,
                active: Mutex::new(None),
                encryption: EncryptionRuntime::default(),
                notifications: Arc::new(Notifications::new()),
                registration: Mutex::new(None),
                presence: Mutex::new(PresenceSettings::default()),
                idle: AtomicBool::new(false),
                is_dnd: AtomicBool::new(false),
                timelines: Default::default(),
                threads: Default::default(),
                send_typing: AtomicBool::new(true),
                public_receipts: AtomicBool::new(true),
                calls: Default::default(),
                members: Default::default(),
                notification_rules: Default::default(),
            }),
        };
        Ok((core, receiver))
    }

    /// Without typing notices only "stopped typing" is still sent, so nobody
    /// is left showing as typing. Without public receipts, reading a room sends
    /// a private receipt: unread counts still sync, others see nothing.
    pub fn set_privacy(&self, send_typing: bool, send_read_receipts: bool) {
        self.inner.send_typing.store(send_typing, Ordering::Relaxed);
        self.inner
            .public_receipts
            .store(send_read_receipts, Ordering::Relaxed);
    }

    /// Where per-profile files such as emoji recents belong.
    pub fn data_dir(&self) -> std::path::PathBuf {
        self.inner.paths.data_dir().to_path_buf()
    }

    pub fn set_notifications_enabled(&self, enabled: bool) {
        self.inner.notifications.set_enabled(enabled);
    }

    /// The room in the foreground window, if that window is focused.
    pub fn set_focused_room(&self, room_id: Option<String>) {
        self.inner.notifications.set_focused_room(room_id);
    }

    /// Check again at presentation time in case the window or setting changed.
    pub fn notifications_allowed_in(&self, room_id: &str) -> bool {
        !self.is_dnd() && self.inner.notifications.allows_room(room_id)
    }

    /// Resolves to `true` if a stored session was restored and sync started.
    pub fn restore(&self) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let result = core.restore_inner().await;
            match &result {
                Ok(true) => {}
                Ok(false) => core.emit(CoreEvent::Session(SessionState::LoggedOut)),
                Err(err) => {
                    warn!("restoring the session failed: {err:#}");
                    core.emit(CoreEvent::Session(SessionState::LoggedOut));
                }
            }
            result
        })
    }

    pub fn login(&self, request: LoginRequest) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            // A password sign-in supersedes registration. Serialize their session activation.
            let mut registration = core.inner.registration.lock().await;
            registration.take();
            core.login_inner(request).await
        })
    }

    pub fn logout(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.logout_inner().await })
    }

    pub fn install_update(&self, asset: UpdateAsset) -> CoreFuture<UpdateOutcome> {
        self.run(update::install(asset))
    }

    /// Select a user presence preset and optional Matrix status message.
    pub fn set_presence(
        &self,
        presence: Presence,
        status_message: Option<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let settings = PresenceSettings {
                presence,
                status_message: status_message.filter(|message| !message.trim().is_empty()),
            };
            core.persist_presence(&settings).await?;
            *core.inner.presence.lock().await = settings.clone();
            core.emit(CoreEvent::OwnPresence(settings.clone()));
            core.inner.idle.store(false, Ordering::Relaxed);
            core.inner
                .is_dnd
                .store(presence.is_dnd(), Ordering::Relaxed);
            let client = core.client().await?;
            apply_presence(&client, &settings, presence, true).await?;
            publish_dnd_marker(&client, presence.is_dnd()).await?;
            Ok(())
        })
    }

    /// Update automatic idle state. Manual DND and Invisible choices are kept.
    pub fn set_idle(&self, idle: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.inner.idle.store(idle, Ordering::Relaxed);
            let settings = core.inner.presence.lock().await.clone();
            let effective = settings.effective_presence(idle);
            core.inner
                .is_dnd
                .store(effective.is_dnd(), Ordering::Relaxed);
            let client = core.client().await?;
            apply_presence(&client, &settings, effective, true).await
        })
    }

    /// Whether this client should suppress desktop notifications for the user.
    ///
    /// Notification dispatch should check this before showing each notification.
    pub fn is_dnd(&self) -> bool {
        self.inner.is_dnd.load(Ordering::Relaxed)
    }

    /// Sends `body` as Markdown. The message appears in the room's timeline as
    /// a local echo right away.
    pub fn send_text(&self, room_id: String, body: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.send_markdown(&room_id, body).await })
    }

    /// Opens the direct chat with `user_id` and returns its room id. Reuses an
    /// existing chat instead of creating a second one.
    pub fn start_dm(&self, user_id: String) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user_id = UserId::parse(user_id.trim()).map_err(|_| {
                anyhow::anyhow!("That is not a valid Matrix ID, e.g. @alice:example.org.")
            })?;
            if user_id.as_str() == client.user_id().map_or("", |own| own.as_str()) {
                bail!("You cannot start a chat with yourself.");
            }
            let room = match client.get_dm_room(&user_id) {
                Some(room) => room,
                None => client
                    .create_dm(&user_id)
                    .await
                    .context("Could not create the chat.")?,
            };
            // The room list only refreshes on the next sync; the UI wants to
            // select the room right away.
            core.emit_room_state(&client).await;
            Ok(room.room_id().to_string())
        })
    }

    pub(crate) fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let runtime = self.inner.runtime.as_ref().expect("runtime is alive");
        runtime.spawn(future)
    }

    pub(crate) fn run<T: Send + 'static>(
        &self,
        future: impl Future<Output = Result<T>> + Send + 'static,
    ) -> CoreFuture<T> {
        let handle = self.spawn(future);
        Box::pin(async move { handle.await.context("core task aborted")? })
    }

    pub(crate) fn emit(&self, event: CoreEvent) {
        // An error means the UI is gone; nothing left to tell.
        let _ = self.inner.events.try_send(event);
    }

    pub(crate) fn calls(&self) -> &crate::call::Calls {
        &self.inner.calls
    }

    pub(crate) fn notification_rules(&self) -> &NotificationRules {
        &self.inner.notification_rules
    }

    pub(crate) fn encryption_runtime(&self) -> &EncryptionRuntime {
        &self.inner.encryption
    }

    pub(crate) async fn client(&self) -> Result<Client> {
        let active = self.inner.active.lock().await;
        Ok(active.as_ref().context("not logged in")?.client.clone())
    }

    async fn restore_inner(&self) -> Result<bool> {
        let Some(stored) = session::load(&self.inner.paths.session_file())? else {
            return Ok(false);
        };
        self.emit(CoreEvent::Session(SessionState::Restoring));
        info!(?stored, "restoring session");

        let client = Client::builder()
            .homeserver_url(&stored.homeserver)
            .sqlite_store(&stored.store_dir, Some(&stored.store_passphrase))
            .handle_refresh_tokens()
            .with_encryption_settings(encryption::encryption_settings())
            .build()
            .await?;
        client.restore_session(stored.session.clone()).await?;
        self.activate(client, stored).await?;
        Ok(true)
    }

    async fn login_inner(&self, request: LoginRequest) -> Result<()> {
        if self.inner.active.lock().await.is_some() {
            bail!("already logged in");
        }
        let store_dir = self
            .inner
            .paths
            .stores_dir()
            .join(session::random_string(16));
        let passphrase = session::random_string(32);

        let result: Result<(Client, StoredSession)> = async {
            let client = Client::builder()
                .server_name_or_homeserver_url(request.homeserver.trim())
                .sqlite_store(&store_dir, Some(&passphrase))
                .handle_refresh_tokens()
                .with_encryption_settings(encryption::encryption_settings())
                .build()
                .await
                .context("homeserver not found")?;
            client
                .matrix_auth()
                .login_username(request.username.trim(), &request.password)
                .initial_device_display_name(crate::DEVICE_DISPLAY_NAME)
                .request_refresh_token()
                .await?;
            let session = client
                .matrix_auth()
                .session()
                .context("no session after login")?;
            let stored = StoredSession {
                homeserver: client.homeserver().to_string(),
                store_dir: store_dir.clone(),
                store_passphrase: passphrase.clone(),
                session,
            };
            session::save(&self.inner.paths.session_file(), &stored)?;
            Ok((client, stored))
        }
        .await;

        match result {
            Ok((client, stored)) => self.activate(client, stored).await,
            Err(err) => {
                let _ = tokio::fs::remove_dir_all(&store_dir).await;
                Err(err)
            }
        }
    }

    async fn activate(&self, client: Client, stored: StoredSession) -> Result<()> {
        let settings = self.load_presence().await;
        *self.inner.presence.lock().await = settings.clone();
        self.inner.idle.store(false, Ordering::Relaxed);
        self.inner
            .is_dnd
            .store(settings.presence.is_dnd(), Ordering::Relaxed);
        // Presence is optional on many servers; it must never block signing in.
        if let Err(err) = apply_presence(&client, &settings, settings.presence, true).await {
            warn!("setting the presence failed: {err:#}");
        }
        if let Err(err) = publish_dnd_marker(&client, settings.presence.is_dnd()).await {
            warn!("publishing the DND marker failed: {err:#}");
        }
        self.emit(CoreEvent::OwnPresence(settings.clone()));

        let events = self.inner.events.clone();
        client.add_event_handler(move |event: PresenceEvent| {
            let events = events.clone();
            async move {
                let content = event.content;
                let last_active_ago = content.last_active_ago.map(u64::from);
                let user_presence = UserPresence {
                    user_id: event.sender.to_string(),
                    state: Presence::from_matrix(content.presence, false),
                    status_msg: content.status_msg,
                    last_active_ago,
                };
                let _ = events.try_send(CoreEvent::Presence(user_presence));
            }
        });

        // Off by default in the SDK; without it attachments show no progress.
        client.send_queue().enable_upload_progress(true);

        let sync = Arc::new(
            SyncService::builder(client.clone())
                .with_offline_mode()
                // A burst of messages can arrive between sync responses.
                .with_room_list_timeline_limit(20)
                .build()
                .await?,
        );
        self.inner
            .notifications
            .register(&client, self.inner.events.clone())
            .await;
        self.inner.notification_rules.attach(&client).await;
        let tasks = vec![
            self.spawn(self.clone().watch_rooms(client.clone())),
            self.spawn(self.clone().watch_sync(sync.clone())),
            self.spawn(self.clone().watch_session(client.clone(), stored.clone())),
            self.spawn(self.clone().watch_encryption(client.clone())),
            self.spawn(self.clone().watch_room_calls(client.clone())),
            self.spawn(self.clone().watch_notification_rules(client.clone())),
        ];
        // Before the first sync, so no incoming verification request is missed.
        self.register_verification_handlers(&client);
        sync.start().await;

        let logged_in = SessionState::LoggedIn {
            user_id: stored.session.meta.user_id.to_string(),
            device_id: stored.session.meta.device_id.to_string(),
        };
        *self.inner.active.lock().await = Some(Active {
            client,
            stored,
            sync,
            tasks,
        });
        // Only now: the UI issues commands as soon as it sees this, and they
        // need the active client.
        self.emit(CoreEvent::Session(logged_in));
        Ok(())
    }

    async fn watch_rooms(self, client: Client) {
        let mut updates = client.subscribe_to_all_room_updates();
        self.emit_room_state(&client).await;
        while let Ok(_) | Err(RecvError::Lagged(_)) = updates.recv().await {
            self.emit_room_state(&client).await;
        }
    }

    /// Spaces first, so the UI never sees rooms that point to unknown spaces.
    pub(crate) async fn emit_room_state(&self, client: &Client) {
        let mut state = room_state::load(client).await;
        self.apply_notification_levels(&mut state.rooms).await;
        self.emit(CoreEvent::Invites(state.invites));
        self.emit(CoreEvent::LeftRooms(state.left_rooms));
        self.emit(CoreEvent::Spaces(state.spaces));
        self.emit(CoreEvent::Rooms(state.rooms));
    }

    async fn watch_sync(self, sync: Arc<SyncService>) {
        let mut states = sync.state();
        while let Some(state) = states.next().await {
            self.emit(CoreEvent::Sync(match state {
                sync_service::State::Idle | sync_service::State::Terminated => SyncState::Idle,
                sync_service::State::Running => SyncState::Running,
                sync_service::State::Offline => SyncState::Offline,
                sync_service::State::Error(err) => SyncState::Error(err.to_string()),
            }));
        }
    }

    /// Persists refreshed tokens and reports an expired session.
    async fn watch_session(self, client: Client, mut stored: StoredSession) {
        let mut changes = client.subscribe_to_session_changes();
        loop {
            match changes.recv().await {
                Ok(SessionChange::TokensRefreshed) => {
                    let Some(session) = client.matrix_auth().session() else {
                        continue;
                    };
                    stored.session = session;
                    if let Err(err) = session::save(&self.inner.paths.session_file(), &stored) {
                        warn!("failed to persist refreshed tokens: {err:#}");
                    }
                }
                Ok(SessionChange::UnknownToken(_)) => self.emit(CoreEvent::SessionExpired),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    }

    async fn logout_inner(&self) -> Result<()> {
        self.leave_call_inner().await;
        let Some(active) = self.inner.active.lock().await.take() else {
            return Ok(());
        };
        self.inner.timelines.clear();
        self.inner.threads.close();
        self.inner.members.close();
        active.sync.stop().await;
        for task in &active.tasks {
            task.abort();
        }
        self.reset_encryption();
        self.inner.notification_rules.detach();
        if let Err(err) = active.client.logout().await {
            // Log out locally anyway; the device stays listed on the server.
            warn!("server-side logout failed: {err:#}");
        }
        drop(active.client);
        session::remove(&self.inner.paths.session_file())?;
        if let Err(err) = tokio::fs::remove_dir_all(&active.stored.store_dir).await {
            warn!("failed to delete the store: {err}");
        }
        self.emit(CoreEvent::Invites(Vec::new()));
        self.emit(CoreEvent::LeftRooms(Vec::new()));
        self.emit(CoreEvent::Rooms(Vec::new()));
        self.emit(CoreEvent::Session(SessionState::LoggedOut));
        self.inner.is_dnd.store(false, Ordering::Relaxed);
        Ok(())
    }

    async fn load_presence(&self) -> PresenceSettings {
        match tokio::fs::read_to_string(self.inner.paths.presence_file()).await {
            Ok(contents) => match PresenceSettings::decode(&contents) {
                Ok(settings) => settings,
                Err(err) => {
                    warn!("failed to decode saved presence: {err}");
                    PresenceSettings::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => PresenceSettings::default(),
            Err(err) => {
                warn!("failed to read saved presence: {err}");
                PresenceSettings::default()
            }
        }
    }

    async fn persist_presence(&self, settings: &PresenceSettings) -> Result<()> {
        tokio::fs::create_dir_all(self.inner.paths.data_dir()).await?;
        tokio::fs::write(self.inner.paths.presence_file(), settings.encode()?).await?;
        Ok(())
    }
}

async fn apply_presence(
    client: &Client,
    settings: &PresenceSettings,
    presence: Presence,
    immediate: bool,
) -> Result<()> {
    // The client stores this state for future sliding sync requests. The
    // immediate request also publishes the status message through Matrix.
    client
        .set_presence(
            presence.to_matrix(),
            immediate.then(|| settings.status_message.clone()).flatten(),
            immediate,
        )
        .await?;
    Ok(())
}

async fn publish_dnd_marker(client: &Client, is_dnd: bool) -> Result<()> {
    let event_type = "app.diddy.presence".into();
    let raw: Raw<AnyGlobalAccountDataEventContent> =
        Raw::from_json_string(serde_json::json!({ "version": 1, "dnd": is_dnd }).to_string())?;
    client
        .account()
        .set_account_data_raw(event_type, raw.cast_unchecked())
        .await?;
    Ok(())
}

/// Most recent activity first, then by name.
pub(crate) fn sort_rooms(rooms: &mut [RoomSummary]) {
    rooms.sort_by(|a, b| {
        b.recency
            .cmp(&a.recency)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(name: &str, recency: Option<u64>) -> RoomSummary {
        RoomSummary {
            id: format!("!{name}:example.org"),
            name: name.into(),
            is_direct: false,
            unread_notifications: 0,
            unread_highlights: 0,
            recency,
            parent_space_ids: Vec::new(),
            dm_user_id: None,
            dm_display_name: None,
            avatar_url: None,
            notification_level: Default::default(),
        }
    }

    #[test]
    fn rooms_sorted_by_recency_then_name() {
        let mut rooms = vec![
            room("beta", None),
            room("Alpha", None),
            room("old", Some(1)),
            room("new", Some(5)),
        ];
        sort_rooms(&mut rooms);
        let names: Vec<_> = rooms.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["new", "old", "Alpha", "beta"]);
    }
}
