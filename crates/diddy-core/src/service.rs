use std::collections::BTreeSet;
#[cfg(not(target_family = "wasm"))]
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use crate::tasks::task::JoinHandle;
use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt as _;
#[cfg(not(target_family = "wasm"))]
use matrix_sdk::config::StoreConfig;
use matrix_sdk::cross_process_lock::CrossProcessLockConfig;
use matrix_sdk::ruma::{
    OwnedUserId, UserId,
    events::{
        AnyGlobalAccountDataEventContent, SyncStateEvent, presence::PresenceEvent,
        space::child::SpaceChildEventContent, typing::SyncTypingEvent,
    },
    serde::Raw,
};
use matrix_sdk::{Client, ClientBuilder, HttpError, Room, SessionChange};
#[cfg(not(target_family = "wasm"))]
use matrix_sdk::{
    SqliteCryptoStore, SqliteEventCacheStore, SqliteMediaStore, SqliteStateStore, Synchronous,
};
use matrix_sdk_ui::sync_service::SyncService;
#[cfg(not(target_family = "wasm"))]
use tokio::runtime::Runtime;
use tokio::sync::{
    Mutex,
    broadcast::error::{RecvError, TryRecvError},
};
use tracing::{info, warn};

use crate::encryption;
use crate::encryption_service::EncryptionRuntime;
use crate::events::{CoreEvent, RoomSummary, SessionState, UserPresence};
use crate::notifications::Notifications;
use crate::paths::AppPaths;
use crate::presence::{Presence, PresenceSettings};
use crate::room_notifications::NotificationRules;
use crate::room_state;
use crate::session::{self, StoredAuth, StoredSession};
use crate::session_end::server_ended_session;
use crate::slots::{Order, Slots};
use crate::space_hierarchy::SpaceListings;
use crate::sync_state::SyncControl;
use crate::update::{self, UpdateAsset, UpdateOutcome};

mod register;
pub use register::{
    EmailField, RegistrationAction, RegistrationCommand, RegistrationForm, RegistrationPolicy,
    RegistrationProgress, RegistrationRequest, RegistrationStep, RegistrationVerification,
    UsernameAvailability, email_problem, normalize_registration_username,
};

mod accounts;
mod asked_state;
#[cfg(test)]
mod bot_sync_tests;
mod bots;
mod cache;
mod closed_dms;
mod create_space;
#[cfg(test)]
mod expired_session_tests;
#[cfg(test)]
mod failing_sync_tests;
#[cfg(test)]
mod held_media_tests;
#[cfg(test)]
mod logout_tests;
#[cfg(test)]
#[cfg(any(feature = "livekit", target_family = "wasm"))]
mod running_call_tests;
#[cfg(test)]
mod store_lock_tests;
#[cfg(test)]
mod subscription_tests;
#[cfg(test)]
mod test_homeserver;
#[cfg(test)]
mod trust_tests;
#[cfg(test)]
mod unsent_tests;
pub use accounts::{BackgroundAccount, SwitchedAccount};
mod devices;
pub(crate) use devices::challenge_password;
pub use devices::{DeviceAccountAction, device_account_url};

mod homeserver;
mod ignored_users;
mod keep_presence;
mod last_place;
mod member_moderation;
mod members;
pub use members::RoomPerson;
mod membership;
pub(crate) mod message_actions;
mod message_trust;
mod oauth;
#[cfg(test)]
mod pack_sync_tests;
pub(crate) mod packs;
mod room_intro;
pub use oauth::{OAuthAuthorization, OAuthLoginRequest};
mod password_reset;
mod pins;
#[cfg(not(target_family = "wasm"))]
mod preload;
mod senders;
mod sso;
pub use sso::{SsoAuthorization, SsoLoginRequest};

mod slash;
mod space_edit;
pub use slash::{RedactReport, RoomAvatar};
mod scheduled;
pub use scheduled::{RoutePreview, ScheduleOutcome, ScheduleRequest};
mod thread_unread;
mod timelines;
pub use timelines::{PAGINATION_BATCH, RoomMessages, rooms_to_prepare};

/// How long logging out of an OAuth session waits for a fresh access token.
const REFRESH_BEFORE_LOGOUT: Duration = Duration::from_secs(10);
/// How long logging out waits for the server before it counts as failed.
const LOGOUT_WAIT: Duration = Duration::from_secs(30);

/// How long the room list waits after a room update or new unread counts
/// before it is rebuilt, so that one sync response is shown at once.
const COUNT_UPDATE_DELAY: Duration = Duration::from_millis(150);

mod profiles;
mod retention;
pub(crate) use membership::wait_for_room;
pub(crate) use retention::{RetentionCache, known_cutoff};
pub(crate) use space_edit::{replace_in_spaces, via_for};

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

#[derive(Clone)]
pub(crate) struct WeakCore(std::sync::Weak<Inner>);

impl WeakCore {
    pub(crate) fn upgrade(&self) -> Option<Core> {
        self.0.upgrade().map(|inner| Core { inner })
    }
}

/// The stack of every runtime thread (workers and blocking). Message HTML is
/// sanitized on them: ruma-html (vendor/ruma-html) bounds the tree it builds and
/// frees it without recursion, and keeps only 100 levels for what recurses
/// afterwards. The rest is margin for recursion over what a server sends: a
/// stack overflow aborts the process, again after every restart. Only address
/// space: pages are used when the stack gets that deep.
#[cfg(not(target_family = "wasm"))]
const RUNTIME_THREAD_STACK: usize = 16 << 20;

/// Threads of [`Core::headless`], which has no pictures to decode.
#[cfg(not(target_family = "wasm"))]
const HEADLESS_WORKERS: usize = 2;

/// The most threads for work that blocks. They come when they are needed and go
/// after ten seconds without work, so a lower limit saves no memory at rest. All
/// accounts open their four stores at the same time, each on such a thread that
/// waits for others ([`open_stores`]): with too few, nothing opens any more.
#[cfg(not(target_family = "wasm"))]
const BLOCKING_THREADS: usize = 32;
#[cfg(not(target_family = "wasm"))]
const _: () = assert!(BLOCKING_THREADS > 4 * (1 + crate::accounts::MAX_BACKGROUND_ACCOUNTS));

/// Shared across all accounts of one process so background accounts do not
/// spin up duplicate multi-threaded Tokio runtimes and thread pools.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct SharedRuntime {
    /// `None` only while dropping.
    runtime: Option<Runtime>,
}

#[cfg(not(target_family = "wasm"))]
impl SharedRuntime {
    fn new(workers: Option<usize>) -> Result<Arc<Self>> {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        if let Some(workers) = workers {
            builder.worker_threads(workers);
        }
        let runtime = builder
            .max_blocking_threads(BLOCKING_THREADS)
            .thread_stack_size(RUNTIME_THREAD_STACK)
            .thread_name("diddy-core")
            .enable_all()
            .build()
            .context("failed to start the Tokio runtime")?;
        Ok(Arc::new(Self {
            runtime: Some(runtime),
        }))
    }

    fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.runtime
            .as_ref()
            .expect("runtime is alive")
            .spawn(future)
    }

    fn handle(&self) -> tokio::runtime::Handle {
        self.runtime
            .as_ref()
            .expect("runtime is alive")
            .handle()
            .clone()
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for SharedRuntime {
    fn drop(&mut self) {
        // The last `Core` may be dropped inside one of the runtime's own tasks,
        // where a blocking shutdown would panic.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(target_family = "wasm")]
pub(crate) struct SharedRuntime;
#[cfg(target_family = "wasm")]
impl SharedRuntime {
    fn new(_: Option<usize>) -> Result<Arc<Self>> {
        Ok(Arc::new(Self))
    }
    fn spawn<F: Future + 'static>(&self, future: F) -> JoinHandle<F::Output> {
        crate::tasks::spawn(future)
    }
}
#[cfg(target_family = "wasm")]
pub type CoreFuture<T> = std::pin::Pin<Box<dyn Future<Output = Result<T>> + 'static>>;
struct Inner {
    runtime: Arc<SharedRuntime>,
    paths: AppPaths,
    events: async_channel::Sender<CoreEvent>,
    active: Mutex<Option<Active>>,
    // The keychain entry may already be gone when unlinking the file fails.
    // Keep the store path so a retry never needs to reload the secrets.
    pending_logout: Mutex<Option<std::path::PathBuf>>,
    #[cfg(target_family = "wasm")]
    browser_base: std::cell::RefCell<Option<matrix_sdk_base::BaseClient>>,
    encryption: EncryptionRuntime,
    notifications: Arc<Notifications>,
    last_place: last_place::LastPlace,
    registration: Mutex<Option<register::PendingRegistration>>,
    /// Held while the session is opened from the stores or left for another
    /// account, so that neither overtakes the other and leaves a second client
    /// on the same stores.
    session_change: Arc<Mutex<()>>,
    /// See [`Core::preload`].
    #[cfg(not(target_family = "wasm"))]
    preload: std::sync::Mutex<preload::Slot<preload::Preload>>,
    /// A browser login waiting for the redirect, see [`Core::oauth_begin`].
    oauth: Mutex<Option<oauth::PendingOAuth>>,
    /// The same for `m.login.sso`, see [`Core::sso_begin`]. Shares the
    /// attempt counter below with the OAuth login.
    sso: Mutex<Option<sso::PendingSso>>,
    /// Number of the latest browser login. Starting or cancelling one moves it
    /// on, which ends whatever is still working on an older one.
    oauth_attempt: tokio::sync::watch::Sender<u64>,
    presence: Mutex<PresenceSettings>,
    /// Serialises network presence/DND publications so a delayed startup task
    /// cannot race with or overwrite a newer manual choice.
    presence_publish: Mutex<()>,
    presence_generation: std::sync::atomic::AtomicU64,
    idle: AtomicBool,
    /// This core's account is the one on screen; the others show as offline
    /// (see [`PresenceSettings::published_presence`]).
    on_screen: AtomicBool,
    is_dnd: AtomicBool,
    timelines: timelines::Timelines,
    threads: message_actions::Threads,
    thread_watch: thread_unread::ThreadWatch,
    /// Cached `in.cinny.room.power_level_tags` per room across room switches.
    role_tags: crate::room_settings::RoleTagCache,
    /// What bots announced, which sync does not bring as state either.
    bots: asked_state::StateCache<crate::bot_announcements::Announcement>,
    /// The same for the image packs of rooms.
    packs: packs::PackCache,
    /// `m.room.retention` per room, which sync does not bring.
    retention: retention::RetentionCache,
    /// Caps concurrent reply-quote fetches when opening or paginating timelines.
    reply_fetches: Slots,
    /// Changes whenever the sync runs again: what failed without a connection
    /// can be asked for once more.
    connected: tokio::sync::watch::Sender<()>,
    /// Server counts the thread watcher found out of date.
    stale_counts: room_state::StaleServerCounts,
    /// Rooms read here whose counts do not show it yet.
    local_reads: std::sync::Mutex<room_state::LocalReads>,
    /// Cached DM partners and space children shared across sync and ad-hoc
    /// room-list rebuilds.
    room_reads: Mutex<room_state::RoomReads>,
    /// The room state last sent to the UI, see [`room_state::RoomStateEcho`].
    room_state_echo: std::sync::Mutex<room_state::RoomStateEcho>,
    /// Privacy settings; see [`Core::set_privacy`].
    send_typing: AtomicBool,
    public_receipts: AtomicBool,
    /// Read by the update watcher before every check.
    update_checks: Arc<update::Config>,
    /// Ensures `update::watch` is spawned at most once (lazily if started as a
    /// background account and later promoted to the foreground), and aborts it
    /// when this `Core` drops on the shared runtime.
    update_watcher: std::sync::Mutex<Option<JoinHandle<()>>>,
    calls: crate::call::Calls,
    message_trust: message_trust::MessageTrust,
    members: members::MemberWatch,
    /// Pages of `/hierarchy` the space browser has opened; see
    /// [`Core::load_space_children`].
    space_listings: SpaceListings,
    notification_rules: NotificationRules,
    /// A password reset whose mail is out, see [`Core::request_password_reset`].
    password_reset: Mutex<Option<password_reset::PendingReset>>,
    profiles: profiles::Profiles,
    /// Messages scheduled to be sent later, see [`Core::schedule_message`].
    scheduled: scheduled::ScheduledState,
    /// Set while [`Core::clear_cache`] runs.
    #[cfg(not(target_family = "wasm"))]
    clearing_cache: AtomicBool,
    /// See [`crate::account_lists`].
    account_lists: crate::account_lists::AccountLists,
    /// The direct chats the user closed, see [`Core::close_dm`].
    closed_dms: closed_dms::ClosedDmCache,
    /// Counts `SessionChange::TokensRefreshed` notifications seen by
    /// `watch_session` (which subscribes before startup tasks and sync begin).
    #[cfg(test)]
    token_refreshes: tokio::sync::watch::Sender<usize>,
    /// A test that waits out a held `Running` makes it short.
    #[cfg(test)]
    running_hold: std::sync::Mutex<Duration>,
}

/// See [`Core::cache_sizes`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheSizes {
    /// Rooms with a live timeline, and the items of those that were open.
    pub timelines: usize,
    pub timeline_items: usize,
    /// Encoded files of Matrix media and link cards, shared by all accounts.
    pub media_files: usize,
    pub media_bytes: usize,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(handle) = self
            .update_watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }
}

struct Active {
    client: Client,
    stored: StoredSession,
    sync: Arc<SyncService>,
    /// The only way to start and stop `sync`.
    sync_control: SyncControl,
    tasks: Vec<JoinHandle<()>>,
}

#[cfg(not(target_family = "wasm"))]
pub type CoreFuture<T> = std::pin::Pin<Box<dyn Future<Output = Result<T>> + Send + 'static>>;

/// Connections per SQLite database, one for writing and one for concurrent
/// reads. An account has four databases and each open connection keeps its own
/// page cache and buffers for the session. The SDK clamps pools to at least 2.
#[cfg(not(target_family = "wasm"))]
const STORE_CONNECTIONS: usize = 2;
#[cfg(not(target_family = "wasm"))]
const STORE_CACHE: u32 = 128_000;

/// The same for an account that starts in the background, which only syncs:
/// two connections per database with less cache.
#[cfg(not(target_family = "wasm"))]
const BACKGROUND_STORE_CONNECTIONS: usize = 2;
#[cfg(not(target_family = "wasm"))]
const BACKGROUND_STORE_CACHE: u32 = 64_000;

/// The store configuration every client of this process opens (#594): the
/// SDK's low-memory defaults, among them a 2 MB journal limit, with a smaller
/// connection pool and page cache. Values are encrypted one by one, so a larger
/// page cache speeds up little and is there once per connection.
///
/// A random passphrase is used as a key. The SDK still opens a store that was
/// written with it as a passphrase, and rewrites its cipher for the key then,
/// after which versions of Diddy before that cannot open the store any more.
#[cfg(not(target_family = "wasm"))]
fn store_config(path: &Path, passphrase: &str) -> matrix_sdk::SqliteStoreConfig {
    let config = matrix_sdk::SqliteStoreConfig::with_low_memory_config(path)
        .pool_max_size(STORE_CONNECTIONS)
        .cache_size(STORE_CACHE);
    match random_store_key(passphrase) {
        Some(key) => config.high_entropy_passphrase(
            Some(&key),
            // How the SDK gets back from the key to the passphrase.
            matrix_sdk_sqlite::Base64Variant::Unpadded,
        ),
        None => config.passphrase(Some(passphrase)),
    }
}

/// The key in a passphrase made by `random_string(32)`: 32 letters and digits
/// are also the base64 of 24 bytes, and those encode to the same text again.
/// Too random to guess, it needs none of the slow hashing that protects a
/// passphrase someone chose. `None` for any other shape, which keeps it.
#[cfg(not(target_family = "wasm"))]
fn random_store_key(passphrase: &str) -> Option<[u8; 24]> {
    use base64::Engine as _;
    if !passphrase.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(passphrase)
        .ok()?
        .try_into()
        .ok()
}

/// Which of an account's four SQLite stores is being configured.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SqliteStoreKind {
    State,
    Crypto,
    EventCache,
    Media,
}

/// `PRAGMA synchronous` mode for each native SQLite store.
///
/// Every store runs in WAL mode (`PRAGMA journal_mode = wal`). Only
/// [`Synchronous::Normal`] for the event cache relies on the fact that its
/// entries are resyncable from the server and that rollback of transactions
/// committed since the last WAL checkpoint is safe after sudden power loss.
///
/// - `EventCache` uses [`Synchronous::Normal`] to avoid an `fsync` per commit
///   during catch-up sync and while storing linked chunks.
/// - `State` keeps [`Synchronous::Full`] because `SqliteStateStore` also holds
///   local-only durable data, such as unsent send-queue requests and local
///   echoes, which a power loss could roll back in WAL mode.
/// - `Media` keeps [`Synchronous::Full`] because `SqliteMediaStore` can hold
///   queued upload attachment bytes (`IgnoreMediaRetentionPolicy::No`), which
///   have no server-side copy to refetch from.
/// - `Crypto` keeps [`Synchronous::Full`] so committed E2EE Olm/Megolm
///   ratchets, device keys, and session state are never lost on sudden OS
///   power loss.
#[cfg(not(target_family = "wasm"))]
const fn store_synchronous(kind: SqliteStoreKind) -> Synchronous {
    match kind {
        SqliteStoreKind::EventCache => Synchronous::Normal,
        SqliteStoreKind::State | SqliteStoreKind::Media | SqliteStoreKind::Crypto => {
            Synchronous::Full
        }
    }
}

/// The SQLite store configurations for the four databases of a session.
#[cfg(not(target_family = "wasm"))]
struct SessionStoreConfigs {
    state: matrix_sdk::SqliteStoreConfig,
    crypto: matrix_sdk::SqliteStoreConfig,
    events: matrix_sdk::SqliteStoreConfig,
    media: matrix_sdk::SqliteStoreConfig,
}

#[cfg(not(target_family = "wasm"))]
fn session_store_configs(path: &Path, passphrase: &str, on_screen: bool) -> SessionStoreConfigs {
    let for_store = |kind| {
        let config = store_config(path, passphrase).synchronous(store_synchronous(kind));
        if on_screen {
            config
        } else {
            config
                .pool_max_size(BACKGROUND_STORE_CONNECTIONS)
                .cache_size(BACKGROUND_STORE_CACHE)
        }
    };
    SessionStoreConfigs {
        state: for_store(SqliteStoreKind::State),
        crypto: for_store(SqliteStoreKind::Crypto),
        events: for_store(SqliteStoreKind::EventCache),
        media: for_store(SqliteStoreKind::Media),
    }
}

/// What the SDK's requests go through: its own client (`HttpSettings::make_client`) with the
/// user's proxy. The SDK's setting for one holds for everything, a server on this computer too,
/// until the next start, and it logs the address with its password.
#[cfg(not(target_family = "wasm"))]
fn matrix_http_client() -> Result<reqwest::Client> {
    Ok(diddy_proxy::client()
        .user_agent("matrix-rust-sdk")
        .tls_version_min(reqwest::tls::Version::TLS_1_2)
        // Finds out that a connection is dead, for instance after a change of the network.
        .http2_keep_alive_interval(Duration::from_secs(10))
        .http2_keep_alive_timeout(Duration::from_secs(5))
        .http2_keep_alive_while_idle(true)
        .timeout(Duration::from_secs(30))
        .build()?)
}

/// The stores of a client in the browser.
#[cfg(target_family = "wasm")]
impl Core {
    async fn browser_store(
        &self,
        builder: ClientBuilder,
        path: &std::path::Path,
        passphrase: &str,
    ) -> Result<ClientBuilder> {
        use matrix_sdk_base::{BaseClient, DmRoomDefinition, ThreadingSupport, store::StoreConfig};
        // The SDK exposes its file helpers only on native targets. Keep a handle
        // to the very same Olm machine for importing and exporting browser files.
        let stores =
            matrix_sdk_indexeddb::IndexeddbStores::open(&path.to_string_lossy(), Some(passphrase))
                .await
                .map_err(crate::tasks::error)?;
        let config = StoreConfig::new(self.store_lock())
            .state_store(stores.state)
            .event_cache_store(stores.event_cache)
            .media_store(stores.media)
            .crypto_store(stores.crypto);
        let mut base = BaseClient::new(
            config,
            ThreadingSupport::Disabled,
            DmRoomDefinition::MatrixSpec,
        );
        let builder = self.with_sender_trust(builder);
        let (strategy, trust) =
            message_trust::sender_trust(self.message_verified_devices_only_in_force());
        base.room_key_recipient_strategy = strategy;
        base.decryption_settings.sender_device_trust_requirement = trust;
        self.inner.browser_base.replace(Some(base.clone()));
        Ok(builder.base_client(base))
    }

    pub(crate) async fn key_store(&self) -> Result<(Client, matrix_sdk_base::crypto::OlmMachine)> {
        let client = self.client().await?;
        let base = self
            .inner
            .browser_base
            .borrow()
            .clone()
            .context("No active store")?;
        anyhow::ensure!(
            base.session_meta()
                .is_some_and(|meta| Some(meta.user_id.as_ref()) == client.user_id()
                    && Some(meta.device_id.as_ref()) == client.device_id()),
            "Session changed"
        );
        let machine = base
            .olm_machine()
            .await
            .clone()
            .context("Encryption is not ready yet")?;
        Ok((client, machine))
    }
}

/// Opens the stores of a session as the SDK's builder does, but all at the same
/// time: the builder opens them in one task, where one waits for the other, and
/// nothing shows until the last one is open. A store from before
/// [`random_store_key`] takes 200,000 rounds of hashing the first time, a few
/// hundred milliseconds of computing.
#[cfg(not(target_family = "wasm"))]
async fn open_stores(
    path: &Path,
    passphrase: &str,
    on_screen: bool,
    lock: CrossProcessLockConfig,
) -> Result<StoreConfig> {
    /// Runs `open` on a thread of its own: the key of an old store takes too
    /// long for the threads that serve everything else.
    async fn elsewhere<S: Send + 'static, E: Into<anyhow::Error> + Send + 'static>(
        open: impl Future<Output = Result<S, E>> + Send + 'static,
    ) -> Result<S> {
        let runtime = tokio::runtime::Handle::current();
        crate::tasks::task::spawn_blocking(move || runtime.block_on(open))
            .await?
            .map_err(Into::into)
    }
    let SessionStoreConfigs {
        state,
        crypto,
        events,
        media,
    } = session_store_configs(path, passphrase, on_screen);
    // An error must not leave the other blocking opens running after a
    // failed login starts removing its temporary directory.
    let (state, crypto, events, media) = tokio::join!(
        elsewhere(async move { SqliteStateStore::open_with_config(&state).await }),
        elsewhere(async move { SqliteCryptoStore::open_with_config(&crypto).await }),
        elsewhere(async move { SqliteEventCacheStore::open_with_config(&events).await }),
        elsewhere(async move { SqliteMediaStore::open_with_config(&media).await }),
    );
    Ok(StoreConfig::new(lock)
        .state_store(state?)
        .crypto_store(crypto?)
        .event_cache_store(events?)
        .media_store(media?))
}

impl Core {
    pub(crate) fn downgrade(&self) -> WeakCore {
        WeakCore(Arc::downgrade(&self.inner))
    }

    /// The receiver must be drained by the UI for as long as the app runs.
    pub fn new(paths: AppPaths) -> Result<(Self, async_channel::Receiver<CoreEvent>)> {
        // #594: the foreground core caps its runtime threads; every worker
        // thread costs stack and allocator memory. If the CPU count is
        // unknown, use the cap.
        let workers = std::thread::available_parallelism()
            .map_or(crate::accounts::FOREGROUND_WORKERS, |cpus| {
                crate::accounts::foreground_workers(cpus.get())
            });
        Self::with_workers(paths, Some(workers))
    }

    /// A core without a screen, for the command line and servers: the account shows as offline to
    /// others and nothing looks for updates.
    #[cfg(not(target_family = "wasm"))]
    pub fn headless(paths: AppPaths) -> Result<(Self, async_channel::Receiver<CoreEvent>)> {
        crate::call::install_tls_provider();
        let runtime = SharedRuntime::new(Some(HEADLESS_WORKERS))?;
        let (core, events) = Self::with_shared_runtime(paths, runtime, false);
        core.inner.on_screen.store(false, Ordering::Relaxed);
        Ok((core, events))
    }

    /// Like [`Core::new`], with at most `workers` runtime threads (`None`:
    /// one per CPU core).
    pub(crate) fn with_workers(
        paths: AppPaths,
        workers: Option<usize>,
    ) -> Result<(Self, async_channel::Receiver<CoreEvent>)> {
        crate::call::install_tls_provider();
        let runtime = SharedRuntime::new(workers)?;
        Ok(Self::with_shared_runtime(paths, runtime, true))
    }

    /// Creates a `Core` sharing an existing Tokio runtime. Background accounts
    /// reuse the foreground core's runtime and skip spawning their own update
    /// watcher until promoted.
    pub(crate) fn with_shared_runtime(
        paths: AppPaths,
        runtime: Arc<SharedRuntime>,
        watch_updates: bool,
    ) -> (Self, async_channel::Receiver<CoreEvent>) {
        let (events, receiver) = async_channel::unbounded();
        let update_checks = Arc::new(update::Config::new());
        let update_watcher = watch_updates
            .then(|| runtime.spawn(update::watch(events.clone(), update_checks.clone())));
        let core = Self {
            inner: Arc::new(Inner {
                runtime,
                paths,
                events,
                active: Mutex::new(None),
                pending_logout: Mutex::new(None),
                #[cfg(target_family = "wasm")]
                browser_base: Default::default(),
                encryption: EncryptionRuntime::default(),
                notifications: Arc::new(Notifications::new()),
                last_place: Default::default(),
                registration: Mutex::new(None),
                session_change: Arc::new(Mutex::new(())),
                #[cfg(not(target_family = "wasm"))]
                preload: Default::default(),
                oauth: Mutex::new(None),
                sso: Mutex::new(None),
                oauth_attempt: tokio::sync::watch::Sender::new(0),
                presence: Mutex::new(PresenceSettings::default()),
                presence_publish: Mutex::new(()),
                presence_generation: std::sync::atomic::AtomicU64::new(0),
                idle: AtomicBool::new(false),
                on_screen: AtomicBool::new(true),
                is_dnd: AtomicBool::new(false),
                timelines: Default::default(),
                threads: Default::default(),
                thread_watch: Default::default(),
                role_tags: Default::default(),
                bots: Default::default(),
                packs: Default::default(),
                retention: Default::default(),
                reply_fetches: Slots::new(4, Order::NewestFirst),
                connected: tokio::sync::watch::Sender::new(()),
                stale_counts: Default::default(),
                local_reads: Default::default(),
                room_reads: Default::default(),
                room_state_echo: Default::default(),
                account_lists: Default::default(),
                closed_dms: Default::default(),
                send_typing: AtomicBool::new(true),
                public_receipts: AtomicBool::new(true),
                update_checks,
                update_watcher: std::sync::Mutex::new(update_watcher),
                calls: Default::default(),
                message_trust: Default::default(),
                members: Default::default(),
                space_listings: Default::default(),
                notification_rules: Default::default(),
                password_reset: Mutex::new(None),
                profiles: Default::default(),
                scheduled: Default::default(),
                #[cfg(not(target_family = "wasm"))]
                clearing_cache: AtomicBool::new(false),
                #[cfg(test)]
                token_refreshes: tokio::sync::watch::Sender::new(0),
                #[cfg(test)]
                running_hold: std::sync::Mutex::new(crate::sync_state::RUNNING_HOLD),
            }),
        };
        (core, receiver)
    }

    /// Whether Diddy looks for newer releases. The first look is delayed, so
    /// switching it off right after the start already prevents it.
    pub fn set_update_checks(&self, enabled: bool) {
        self.inner.update_checks.set_enabled(enabled);
        if enabled {
            let mut slot = self
                .inner
                .update_watcher
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.is_none() {
                *slot = Some(self.inner.runtime.spawn(update::watch(
                    self.inner.events.clone(),
                    self.inner.update_checks.clone(),
                )));
            }
        }
    }

    /// Looks for a newer release right away, also while the hourly checks
    /// are off. The [`CoreEvent::UpdateAvailable`] of the update, if any; it
    /// is not sent as an event.
    pub fn check_for_update_now(
        &self,
        repository: String,
        channel: crate::UpdateChannel,
    ) -> CoreFuture<Option<CoreEvent>> {
        self.run(async move { update::check_now(&repository, channel).await })
    }

    pub fn set_update_channel(&self, channel: crate::UpdateChannel) {
        self.inner.update_checks.set_channel(channel);
    }

    /// The GitHub `owner/name` that publishes the releases; empty or invalid
    /// means Diddy's own. A change is looked up right away.
    pub fn set_update_repository(&self, repository: &str) {
        self.inner.update_checks.set_repository(repository);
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

    /// See [`AppPaths::drafts_file`].
    pub fn drafts_file(&self) -> std::path::PathBuf {
        self.inner.paths.drafts_file()
    }

    /// Where per-profile files such as emoji recents belong.
    pub fn data_dir(&self) -> std::path::PathBuf {
        self.inner.paths.data_dir().to_path_buf()
    }

    pub(crate) fn playback_paths(&self) -> &AppPaths {
        &self.inner.paths
    }

    /// The language files this device loaded, shared by all accounts of the
    /// profile, see [`crate::languages`].
    pub fn languages_dir(&self) -> std::path::PathBuf {
        self.inner.paths.root_dir().join("languages")
    }

    pub fn set_notifications_enabled(&self, enabled: bool) {
        self.inner.notifications.set_enabled(enabled);
    }

    /// How much of a message the notifications of this core show.
    pub fn set_notification_content(&self, content: crate::settings::NotificationContent) {
        self.inner.notifications.set_content(content);
    }

    /// The room in the foreground window, if that window is focused.
    pub fn set_focused_room(&self, room_id: Option<String>) {
        self.inner.notifications.set_focused_room(room_id);
    }

    /// Check again at presentation time in case the window or setting changed.
    pub fn notifications_allowed_in(&self, room_id: &str) -> bool {
        !self.is_dnd() && self.inner.notifications.allows_room(room_id)
    }

    /// Whether an incoming call may make noise. Unlike a message, it rings
    /// even when its room is the one on screen.
    pub fn call_alerts_allowed(&self) -> bool {
        !self.is_dnd() && self.inner.notifications.enabled()
    }

    /// Resolves to `true` if a stored session was restored and sync started.
    pub fn restore(&self) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move {
            let _session = core.inner.session_change.lock().await;
            if core.inner.pending_logout.lock().await.is_some() {
                bail!("Finish signing out before restoring the session.");
            }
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

    /// Ends the session on the server and removes it from this device. If
    /// the server cannot be told, nothing is removed and the session goes
    /// on; [`Core::logout_locally`] removes it all the same.
    pub fn logout(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.end_server_session().await?;
            core.remove_session().await
        })
    }

    /// Removes the session from this device without telling the server,
    /// where it stays signed in until it is removed from another device.
    pub fn logout_locally(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move { core.remove_session().await })
    }

    /// "Try again" of the connection card: stops the sync and starts it
    /// afresh, so that it asks the homeserver now instead of waiting for its
    /// own next attempt. Without a session there is nothing to do.
    pub fn retry_sync(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let sync = core
                .inner
                .active
                .lock()
                .await
                .as_ref()
                .map(|active| active.sync_control.clone());
            if let Some(sync) = sync {
                sync.stop().await;
                sync.start().await;
            }
            Ok(())
        })
    }

    /// The device has slept, or the system had suspended the app: asks the homeserver at once
    /// what is new, over a connection that works.
    pub fn woke(&self) {
        let core = self.clone();
        self.spawn(async move {
            let active = core.inner.active.lock().await;
            let session = active
                .as_ref()
                .map(|active| (active.client.clone(), active.sync_control.clone()));
            drop(active);
            let Some((client, sync)) = session else {
                return;
            };
            core.spawn(probe_connections(client));
            // They have to take the old connections first, or the sync gets one.
            crate::tasks::time::sleep(PROBE_HEAD_START).await;
            sync.woke().await;
        });
    }

    /// The access token of the signed-in session, for Settings → Developer
    /// Tools' "Copy".
    pub fn access_token(&self) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            core.client()
                .await?
                .access_token()
                .context(diddy_i18n::t!("The session has no access token."))
        })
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
            core.inner
                .presence_generation
                .fetch_add(1, Ordering::AcqRel);
            core.inner.idle.store(false, Ordering::Relaxed);
            let published = settings.published_presence(core.is_on_screen(), false);
            core.inner
                .is_dnd
                .store(presence.is_dnd(), Ordering::Relaxed);
            // After the flag: the UI re-reads it to start or stop ringing.
            core.emit(CoreEvent::OwnPresence(settings.clone()));
            let client = core.client().await?;
            let _publish = core.inner.presence_publish.lock().await;
            apply_presence(&client, &settings, published, true).await?;
            publish_dnd_marker(&client, presence.is_dnd()).await?;
            drop(_publish);
            // Other Diddy clients read the status from the profile.
            core.mirror_status(presence);
            Ok(())
        })
    }

    /// Update automatic idle state. Manual DND and Invisible choices are kept.
    /// Only the account on screen goes idle (the others are offline anyway):
    /// a core in the background only remembers the state, for when it is
    /// brought on screen.
    pub fn set_idle(&self, idle: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.inner.idle.store(idle, Ordering::Relaxed);
            if !core.is_on_screen() {
                return Ok(());
            }
            core.publish_presence().await
        })
    }

    /// Whether this core's account is the one on screen.
    pub fn is_on_screen(&self) -> bool {
        self.inner.on_screen.load(Ordering::Relaxed)
    }

    /// Drops what this core only keeps to show things faster, for when nobody
    /// looks at the app: the window is closed or the user went away. The open
    /// room stays.
    pub fn release_memory(&self) {
        self.inner.timelines.drop_idle();
        let core = self.clone();
        self.spawn(async move { core.subscribe_only_shown().await });
        self.inner.retention.clear();
        self.inner.role_tags.clear();
        self.inner.bots.drop_unwatched();
        self.inner.packs.drop_unwatched();
        self.inner.profiles.release_memory();
        self.inner.thread_watch.invalidate_lists();
        self.inner.members.release_memory();
        crate::media::clear_cache();
        crate::link_preview::clear_cache();
    }

    /// How much the caches of this core hold.
    pub fn cache_sizes(&self) -> CacheSizes {
        let (timelines, timeline_items) = self.inner.timelines.size();
        let (media_files, media_bytes) = crate::media::cache_size();
        CacheSizes {
            timelines,
            timeline_items,
            media_files,
            media_bytes,
        }
    }

    async fn apply_on_screen(&self, on_screen: bool) -> Result<()> {
        let changed = self.inner.on_screen.swap(on_screen, Ordering::Relaxed) != on_screen;
        if !changed || self.inner.active.lock().await.is_none() {
            return Ok(());
        }
        self.publish_presence().await
    }

    /// Notes whether this account is on screen and tells the server in the
    /// background: nothing on screen waits for the answer. Of several changes
    /// in a row the last one wins, see [`Self::publish_presence`].
    fn show_on_screen(&self, on_screen: bool) {
        if self.inner.on_screen.swap(on_screen, Ordering::Relaxed) == on_screen {
            return;
        }
        let core = self.clone();
        self.spawn(async move {
            if core.inner.active.lock().await.is_some()
                && let Err(err) = core.publish_presence().await
            {
                warn!(
                    on_screen,
                    "setting the presence of an account failed: {err:#}"
                );
            }
        });
    }

    /// Tells the server the presence this account shows now, from its chosen
    /// preset, automatic idle and whether it is on screen.
    async fn publish_presence(&self) -> Result<()> {
        // Supersedes a sign-in publication that has not run yet.
        self.inner
            .presence_generation
            .fetch_add(1, Ordering::AcqRel);
        let client = self.client().await?;
        // One at a time, each with what holds once it is its turn, so an older
        // state never goes out after a newer one.
        let _publish = self.inner.presence_publish.lock().await;
        let settings = self.inner.presence.lock().await.clone();
        let published = settings
            .published_presence(self.is_on_screen(), self.inner.idle.load(Ordering::Relaxed));
        self.inner
            .is_dnd
            .store(settings.presence.is_dnd(), Ordering::Relaxed);
        apply_presence(&client, &settings, published, true).await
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
        self.send_message(room_id, body.into())
    }

    /// Opens the direct chat with `user_id` and returns its room id. Reuses an
    /// existing chat instead of creating a second one; a new one is encrypted.
    pub fn start_dm(&self, user_id: String) -> CoreFuture<String> {
        self.create_chat(user_id, true)
    }

    /// The Create Chat page: like [`Core::start_dm`], with the choice whether
    /// a new chat is end-to-end encrypted. An existing chat is reused as it is.
    pub fn create_chat(&self, user_id: String, encrypted: bool) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user_id = UserId::parse(user_id.trim()).map_err(|_| {
                anyhow::anyhow!(diddy_i18n::t!(
                    "That is not a valid Matrix ID, e.g. @alice:example.org."
                ))
            })?;
            if user_id.as_str() == client.user_id().map_or("", |own| own.as_str()) {
                bail!(diddy_i18n::t!("You cannot start a chat with yourself."));
            }
            let room = match client.get_dm_room(&user_id) {
                Some(room) => room,
                None => {
                    // Invite only people who exist (#425).
                    let lookup = crate::other_servers::profile(&client, &user_id).await;
                    let kind = lookup
                        .as_ref()
                        .err()
                        .and_then(|err| err.client_api_error_kind());
                    if let Some(message) = crate::direct::unknown_user_error(kind, user_id.as_str())
                    {
                        bail!(message);
                    }
                    if let Err(err) = &lookup {
                        warn!(%user_id, "profile lookup before creating a chat failed: {err:#}");
                    }
                    membership::create_dm(&client, vec![user_id], encrypted).await?
                }
            };
            // The room list only refreshes on the next sync; the UI wants to
            // select the room right away.
            core.emit_room_state(&client).await;
            Ok(room.room_id().to_string())
        })
    }

    pub(crate) fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + crate::tasks::SendOutsideWasm + 'static,
        F::Output: crate::tasks::SendOutsideWasm + 'static,
    {
        self.inner.runtime.spawn(future)
    }

    /// Runs `future` until the session ends. Without a session it does not run at all.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn spawn_for_session(
        &self,
        future: impl Future<Output = ()> + Send + 'static,
    ) {
        if let Some(active) = self.inner.active.lock().await.as_mut() {
            active.tasks.push(self.spawn(future));
        }
    }

    /// For things that must bind a socket before they can run a task (the player server).
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.inner.runtime.handle()
    }

    pub(crate) fn run<T: crate::tasks::SendOutsideWasm + 'static>(
        &self,
        future: impl Future<Output = Result<T>> + crate::tasks::SendOutsideWasm + 'static,
    ) -> CoreFuture<T> {
        let handle = self.spawn(future);
        Box::pin(async move {
            handle
                .await
                .map_err(crate::tasks::error)
                .context("core task aborted")?
                .map_err(crate::no_answer::worded)
        })
    }

    pub(crate) fn emit(&self, event: CoreEvent) {
        // The UI empties its lists on every session state but signed in, so
        // the next room state has to go out whole.
        if matches!(&event, CoreEvent::Session(session) if !matches!(session, SessionState::LoggedIn { .. }))
        {
            self.forget_room_state();
        }
        // An error means the UI is gone; nothing left to tell.
        let _ = self.inner.events.try_send(event);
    }

    /// The joined rooms as [`CoreEvent::Rooms`] had them last, without spaces.
    pub fn rooms(&self) -> Vec<crate::events::RoomSummary> {
        self.known_rooms()
    }

    /// The joined spaces as [`CoreEvent::Spaces`] had them last.
    pub fn spaces(&self) -> Vec<crate::events::SpaceSummary> {
        self.room_state_echo().spaces().to_vec()
    }

    /// The invites as [`CoreEvent::Invites`] had them last.
    pub fn invites(&self) -> Vec<crate::InviteSummary> {
        self.room_state_echo().invites().to_vec()
    }

    fn room_state_echo(&self) -> std::sync::MutexGuard<'_, room_state::RoomStateEcho> {
        self.inner
            .room_state_echo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Resolves once the server has told of the rooms since the sign-in, and [`Core::rooms`] has
    /// them. [`crate::SyncState::Running`] comes before that: it says that the sync has begun.
    #[cfg(not(target_family = "wasm"))]
    pub fn synced(&self) -> CoreFuture<()> {
        use matrix_sdk_ui::room_list_service::State;
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let sync = core.sync_service().await.context("not logged in")?;
            let mut state = sync.room_list_service().state();
            while state.get() != State::Running {
                state.next().await.context("the sync has ended")?;
            }
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// The rooms the UI shows.
    fn known_rooms(&self) -> Vec<crate::events::RoomSummary> {
        self.room_state_echo().rooms().to_vec()
    }

    fn forget_room_state(&self) {
        self.room_state_echo().forget();
    }

    pub(crate) fn account_lists(&self) -> &crate::account_lists::AccountLists {
        &self.inner.account_lists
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

    pub(crate) fn space_listings(&self) -> &SpaceListings {
        &self.inner.space_listings
    }

    pub(crate) fn retention_cache(&self) -> &retention::RetentionCache {
        &self.inner.retention
    }

    pub(crate) fn role_tags(&self) -> &crate::room_settings::RoleTagCache {
        &self.inner.role_tags
    }

    /// Notifies whenever Matrix sync returns to `Running` so stalled network
    /// requests can abort dead sockets and retry cleanly.
    pub(crate) fn subscribe_connected(&self) -> tokio::sync::watch::Receiver<()> {
        self.inner.connected.subscribe()
    }

    /// Clients that let the SDK open their stores need only the builder.
    pub(crate) fn client_builder(&self) -> Result<ClientBuilder> {
        Ok(self.builder_and_lock()?.0)
    }

    /// Every client starts here (`clippy.toml` refuses `Client::builder`).
    /// The client and its separately opened stores must use the same lock,
    /// even if another process releases the profile while we open them.
    #[allow(clippy::disallowed_methods)]
    fn builder_and_lock(&self) -> Result<(ClientBuilder, CrossProcessLockConfig)> {
        let lock = self.store_lock();
        let builder = Client::builder().cross_process_store_config(lock.clone());
        #[cfg(not(target_family = "wasm"))]
        let builder = builder.http_client(matrix_http_client()?);
        Ok((builder, lock))
    }

    fn store_lock(&self) -> CrossProcessLockConfig {
        crate::profile_lock::store_lock(self.inner.paths.root_dir())
    }

    pub(crate) async fn client(&self) -> Result<Client> {
        let active = self.inner.active.lock().await;
        Ok(active.as_ref().context("not logged in")?.client.clone())
    }

    async fn load_session(&self) -> Result<Option<StoredSession>> {
        let path = self.inner.paths.session_file();
        crate::tasks::task::spawn_blocking(move || session::load(&path))
            .await
            .map_err(crate::tasks::error)
            .context("loading the session was interrupted")?
    }

    async fn restore_inner(&self) -> Result<bool> {
        #[cfg(not(target_family = "wasm"))]
        let (stored, stores) = match self.take_preload().await {
            Some(preloaded) => (preloaded.session, Some(preloaded.stores)),
            None => (self.load_session().await?, None),
        };
        #[cfg(target_family = "wasm")]
        let stored = self.load_session().await?;
        let Some(stored) = stored else {
            return Ok(false);
        };
        self.emit(CoreEvent::Session(SessionState::Restoring));
        info!(?stored, "restoring session");

        let builder = self.client_builder()?.homeserver_url(&stored.homeserver);
        #[cfg(not(target_family = "wasm"))]
        let stores = match stores {
            Some(stores) => stores.await.ok().flatten(),
            None => None,
        };
        #[cfg(not(target_family = "wasm"))]
        let builder = builder.store_config(match stores {
            Some(stores) => stores,
            None => {
                open_stores(
                    &stored.store_dir,
                    &stored.store_passphrase,
                    self.is_on_screen(),
                    self.store_lock(),
                )
                .await?
            }
        });
        #[cfg(target_family = "wasm")]
        let builder = self
            .browser_store(builder, &stored.store_dir, &stored.store_passphrase)
            .await?;
        #[cfg(not(target_family = "wasm"))]
        let builder = self.with_sender_trust(builder);
        let client = builder
            .handle_refresh_tokens()
            .with_encryption_settings(encryption::encryption_settings())
            .build()
            .await
            .map_err(crate::tasks::error)?;
        // Before restoring: an expired access token is refreshed by the very
        // first request, so register both the persistence callback and the
        // session-change subscription first.
        self.persist_token_refreshes(&client, &stored);
        let session_changes = client.subscribe_to_session_changes();
        // Matrix and OAuth sessions restore through the same call.
        client
            .restore_session(stored.session.auth_session())
            .await
            .map_err(crate::tasks::error)?;
        self.activate_with_session_changes(client, stored, session_changes)
            .await?;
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
            let homeserver = request.homeserver.trim();
            let client = homeserver::new_session(
                self,
                homeserver,
                &store_dir,
                &passphrase,
                homeserver::Purpose::SignIn,
            )
            .await?;
            client
                .matrix_auth()
                .login_username(request.username.trim(), &request.password)
                .initial_device_display_name(crate::device_display_name())
                .request_refresh_token()
                .await
                .map_err(crate::tasks::error)?;
            let session = client
                .matrix_auth()
                .session()
                .context("no session after login")?;
            let stored = StoredSession {
                homeserver: client.homeserver().to_string(),
                store_dir: store_dir.clone(),
                store_passphrase: passphrase.clone(),
                session: StoredAuth::Matrix(session),
            };
            self.save_session(stored.clone()).await?;
            Ok((client, stored))
        }
        .await;

        match result {
            Ok((client, stored)) => self.activate(client, stored).await,
            Err(err) => {
                let _ = crate::tasks::fs::remove_dir_all(&store_dir).await;
                Err(err)
            }
        }
    }

    /// Writes rotated tokens to disk from inside the refresh itself, so that
    /// none is lost to a refresh that happens before a listener is up. OAuth
    /// issuers replace the refresh token every time; losing the new one means
    /// being signed out on the next start.
    fn persist_token_refreshes(&self, client: &Client, stored: &StoredSession) {
        let path = self.inner.paths.session_file();
        let stored = stored.clone();
        // Only fails if the callbacks are already set, which restoring does
        // before `activate` gets here.
        let _ = client.set_session_callbacks(
            // Reloading is for the cross-process refresh lock, which is off.
            Box::new(|client| {
                client
                    .session_tokens()
                    .ok_or_else(|| "not logged in".into())
            }),
            Box::new(move |client| {
                if let Some(tokens) = client.session_tokens() {
                    session::save_refreshed(&path, &stored, tokens)?;
                }
                Ok(())
            }),
        );
    }

    async fn activate(&self, client: Client, stored: StoredSession) -> Result<()> {
        let session_changes = client.subscribe_to_session_changes();
        self.activate_with_session_changes(client, stored, session_changes)
            .await
    }

    async fn activate_with_session_changes(
        &self,
        client: Client,
        stored: StoredSession,
        session_changes: tokio::sync::broadcast::Receiver<SessionChange>,
    ) -> Result<()> {
        // Media downloads through the SDK stop at a size cap and abort dead
        // sockets when sync reconnects.
        client
            .set_media_fetcher(crate::media_fetch::CappedMediaFetcher::with_reconnect(
                self.subscribe_connected(),
            ))
            .await;
        self.persist_token_refreshes(&client, &stored);
        let settings = self.load_presence().await;
        *self.inner.presence.lock().await = settings.clone();
        let startup_presence_gen = self
            .inner
            .presence_generation
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        self.inner.idle.store(false, Ordering::Relaxed);
        self.inner
            .is_dnd
            .store(settings.presence.is_dnd(), Ordering::Relaxed);
        // Set the SDK's local presence state synchronously (no HTTP request)
        // before starting sliding sync so saved Invisible/Offline does not
        // briefly advertise Online. An account in the background starts as
        // offline.
        let published = settings.published_presence(self.is_on_screen(), false);
        if let Err(err) = apply_presence(&client, &settings, published, false).await {
            warn!("setting local presence failed: {err:#}");
        }
        self.emit(CoreEvent::OwnPresence(settings.clone()));

        // Keep the SDK's on-disk SQLite media cache bounded so it does not
        // grow without limit across sessions.
        let retention = matrix_sdk::media::MediaRetentionPolicy::empty()
            .with_max_cache_size(Some(256 * 1024 * 1024))
            .with_max_file_size(Some(crate::media::MAX_STORED_MEDIA_BYTES as u64))
            .with_last_access_expiry(Some(Duration::from_secs(30 * 24 * 3600)))
            .with_cleanup_frequency(Some(Duration::from_secs(24 * 3600)));
        if let Err(err) = client.media().set_media_retention_policy(retention).await {
            warn!("setting media retention policy failed: {err:#}");
        }

        let events = self.inner.events.clone();
        client.add_event_handler(move |event: PresenceEvent| {
            let events = events.clone();
            async move {
                let content = event.content;
                let last_active_ago = content.last_active_ago.map(u64::from);
                let user_presence = UserPresence {
                    user_id: event.sender.to_string(),
                    state: Presence::from_matrix(content.presence, false),
                    status_msg: crate::visible_text::clean_name(content.status_msg.as_deref()),
                    last_active_ago,
                };
                let _ = events.try_send(CoreEvent::Presence(user_presence));
            }
        });

        let events = self.inner.events.clone();
        let own_user = client.user_id().map(ToOwned::to_owned);
        client.add_event_handler(move |event: SyncTypingEvent, room: Room| {
            let typing = others_typing(&event.content.user_ids, own_user.as_deref());
            let _ = events.try_send(CoreEvent::RoomTyping {
                room_id: room.room_id().to_string(),
                typing,
            });
            async {}
        });

        let events = self.inner.events.clone();
        client.add_event_handler(
            move |_: SyncStateEvent<SpaceChildEventContent>, room: Room| {
                let _ = events.try_send(CoreEvent::SpaceChildChanged {
                    space_id: room.room_id().to_string(),
                });
                async {}
            },
        );

        crate::space_order::watch_space_order(&client, self.inner.events.clone()).await;
        self.watch_account_lists(&client);
        self.watch_own_profile(&client);
        self.watch_given_badges(&client);
        self.watch_profile_keys(&client);
        self.watch_closed_dms(&client);
        crate::settings_sync::watch(&client, self.inner.events.clone());

        // Off by default in the SDK; without it attachments show no progress.
        client.send_queue().enable_upload_progress(true);

        let sync = Arc::new(
            SyncService::builder(client.clone())
                .with_offline_mode()
                // A burst of messages can arrive between sync responses. What is
                // past the limit is in no response, and nobody is notified of it.
                .with_room_list_timeline_limit(20)
                .build()
                .await
                .map_err(crate::tasks::error)?,
        );
        self.inner
            .notifications
            .register(&client, self.inner.events.clone())
            .await;
        self.inner.notification_rules.attach(&client).await;
        let presence_client = client.clone();
        let presence_settings = settings;
        let presence_core = self.downgrade();
        let (announce, announced) = tokio::sync::oneshot::channel();
        let (sync_control, sync_requests) = SyncControl::new();
        let tasks = vec![
            self.spawn(async move {
                let Some(core) = presence_core.upgrade() else {
                    return;
                };
                let _publish = core.inner.presence_publish.lock().await;
                if core.inner.presence_generation.load(Ordering::Acquire) != startup_presence_gen {
                    return;
                }
                // Presence is optional on many servers; never block sign-in or
                // initial sync on these two HTTP PUT round-trips.
                let published = presence_settings.published_presence(core.is_on_screen(), false);
                if let Err(err) =
                    apply_presence(&presence_client, &presence_settings, published, true).await
                {
                    warn!("setting the presence failed: {err:#}");
                }
                if core.inner.presence_generation.load(Ordering::Acquire) != startup_presence_gen {
                    return;
                }
                if let Err(err) =
                    publish_dnd_marker(&presence_client, presence_settings.presence.is_dnd()).await
                {
                    warn!("publishing the DND marker failed: {err:#}");
                }
            }),
            self.spawn(self.clone().watch_rooms(client.clone())),
            self.spawn(
                self.clone()
                    .watch_rooms_listed(client.clone(), sync.clone()),
            ),
            self.spawn(
                self.clone()
                    .ask_for_own_profile(stored.session.meta().user_id.to_string()),
            ),
            self.spawn(self.clone().keep_own_profile_published(client.clone())),
            self.spawn(self.clone().prepare_first_rooms()),
            self.spawn(self.clone().run_sync(sync.clone(), sync_requests)),
            self.spawn(self.clone().watch_session(
                session_changes,
                sync_control.clone(),
                announced,
            )),
            self.spawn(self.clone().watch_encryption(client.clone())),
            self.spawn(self.clone().watch_room_calls(client.clone())),
            self.spawn(self.clone().watch_notification_rules(client.clone())),
            self.spawn(self.clone().watch_scheduled(client.clone())),
            self.spawn(crate::send_retry::watch(
                client.clone(),
                self.inner.connected.subscribe(),
            )),
            self.spawn({
                let core = self.clone();
                crate::send_refused::watch(client.clone(), move |what, reason| {
                    core.emit(CoreEvent::Refused { what, reason });
                })
            }),
            self.spawn(
                self.downgrade()
                    .keep_presence(client.clone(), keep_presence::Keeper::default()),
            ),
            #[cfg(any(feature = "livekit", target_family = "wasm"))]
            self.spawn(crate::running_calls::find(
                client.clone(),
                self.inner.connected.subscribe(),
            )),
        ];
        // Before the first sync, so no incoming verification request or call
        // is missed.
        self.register_verification_handlers(&client);
        self.register_incoming_call_handler(&client);
        sync_control.start().await;

        let logged_in = SessionState::LoggedIn {
            user_id: stored.session.meta().user_id.to_string(),
            device_id: stored.session.meta().device_id.to_string(),
        };
        *self.inner.active.lock().await = Some(Active {
            client,
            stored,
            sync,
            sync_control,
            tasks,
        });
        // Only now: the UI issues commands as soon as it sees this, and they
        // need the active client.
        self.emit(CoreEvent::Session(logged_in));
        // Only now may an expiry be reported, see `watch_session`.
        let _ = announce.send(());
        self.record_account_login().await;
        Ok(())
    }

    async fn watch_rooms(self, client: Client) {
        let mut updates = client.subscribe_to_all_room_updates();
        // The SDK counts unread messages itself (see `room_state::select_counts`)
        // once the event cache has processed a sync response, which is after
        // the response went out as a room update.
        let mut infos = client.room_info_notable_update_receiver();
        // Before the last messages are read, or a change in between is lost.
        let mut trust_changes = std::pin::pin!(crate::trust::refresh::changes(&client).await);
        self.emit_first_room_state(&client).await;
        loop {
            tokio::select! {
                update = updates.recv() => match update {
                    Ok(update) => {
                        let rooms = changed_mention_rooms(&update);
                        if !rooms.is_empty() {
                            self.emit(CoreEvent::MentionDataChanged(Some(rooms)));
                        }
                        self.inner.bots.synced(&update);
                        self.packs_synced(&client, &update);
                        let mut reads = self.inner.room_reads.lock().await;
                        forget_rooms(
                            &mut reads,
                            &self.inner.role_tags,
                            &self.inner.thread_watch,
                            &self.inner.timelines,
                            &update,
                        );
                    }
                    Err(RecvError::Lagged(_)) => {
                        self.inner.room_reads.lock().await.clear();
                        self.inner.role_tags.clear();
                        self.emit(CoreEvent::MentionDataChanged(None));
                        self.inner.bots.missed_updates();
                        self.inner.packs.missed_updates();
                        self.inner.thread_watch.invalidate_lists();
                        self.inner.timelines.forget_all_read();
                    }
                    Err(RecvError::Closed) => break,
                },
                info = infos.recv() => match info {
                    Ok(info) => {
                        // Loading the member list and a new last message send
                        // no room update, only this.
                        let mut reads = self.inner.room_reads.lock().await;
                        reads.apply_info(&info.room_id, info.reasons);
                        drop(reads);
                        if room_state::members_may_have_changed(info.reasons) {
                            self.inner.timelines.forget_read(&info.room_id);
                        }
                        if !room_state::list_may_have_changed(info.reasons) {
                            continue;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        self.inner.room_reads.lock().await.clear();
                        self.inner.timelines.forget_all_read();
                    }
                    Err(RecvError::Closed) => break,
                },
                Some(changed) = trust_changes.next() => {
                    if !self.inner.room_reads.lock().await.trust_changed(&changed) {
                        continue;
                    }
                }
            }
            // A sync response updates many rooms and their counts in a row,
            // and the first sync brings hundreds of responses: the room list
            // is rebuilt once for all of them, not once per room.
            crate::tasks::time::sleep(COUNT_UPDATE_DELAY).await;
            // The updates taken here need telling as much as the one above.
            let mut mentions = MentionChanges::default();
            {
                let mut reads = self.inner.room_reads.lock().await;
                loop {
                    match updates.try_recv() {
                        Ok(update) => {
                            mentions.take(&update);
                            self.inner.bots.synced(&update);
                            self.packs_synced(&client, &update);
                            forget_rooms(
                                &mut reads,
                                &self.inner.role_tags,
                                &self.inner.thread_watch,
                                &self.inner.timelines,
                                &update,
                            );
                        }
                        Err(TryRecvError::Lagged(_)) => {
                            mentions.missed();
                            reads.clear();
                            self.inner.role_tags.clear();
                            self.inner.bots.missed_updates();
                            self.inner.packs.missed_updates();
                            self.inner.thread_watch.invalidate_lists();
                            self.inner.timelines.forget_all_read();
                        }
                        Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                    }
                }
                loop {
                    match infos.try_recv() {
                        Ok(info) => {
                            reads.apply_info(&info.room_id, info.reasons);
                            if room_state::members_may_have_changed(info.reasons) {
                                self.inner.timelines.forget_read(&info.room_id);
                            }
                        }
                        Err(TryRecvError::Lagged(_)) => {
                            reads.clear();
                            self.inner.timelines.forget_all_read();
                        }
                        Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                    }
                }
            }
            if let Some(changed) = mentions.into_event() {
                self.emit(changed);
            }
            self.ask_for_missed_bots(&client);
            self.emit_room_state(&client).await;
        }
    }

    /// Spaces first, so the UI never sees rooms that point to unknown spaces.
    /// Reuses cached DM partners and space children for unchanged rooms.
    pub(crate) async fn emit_room_state(&self, client: &Client) {
        let mut reads = self.inner.room_reads.lock().await;
        self.emit_room_state_with(client, &mut reads, room_state::Previews::All)
            .await;
    }

    /// The first room state of a session: sent without the last messages of
    /// the rooms that are no direct chats, then again with them. The lock is
    /// held throughout, so no other rebuild comes in between.
    async fn emit_first_room_state(&self, client: &Client) {
        let mut reads = self.inner.room_reads.lock().await;
        for previews in [room_state::Previews::DirectChats, room_state::Previews::All] {
            self.emit_room_state_with(client, &mut reads, previews)
                .await;
        }
    }

    /// [`Self::emit_room_state`], reading again only what `reads` does not
    /// hold.
    async fn emit_room_state_with(
        &self,
        client: &Client,
        reads: &mut room_state::RoomReads,
        previews: room_state::Previews,
    ) {
        let mut state = room_state::load(client, reads, &self.inner.retention, previews).await;
        let closed = self.closed_dms(client).await;
        crate::closed_dms::apply_closed(&mut state.rooms, &closed);
        self.apply_notification_levels(&mut state.rooms).await;
        // Held while sending, so concurrent rebuilds cannot interleave.
        let mut echo = self
            .inner
            .room_state_echo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Not before: see `emit_counts`.
        self.count_unread(client, &mut state.rooms);
        for event in echo.changes(state) {
            self.emit(event);
        }
    }

    /// Sends the room list again if the unread counts changed, without loading it.
    fn emit_counts(&self, client: &Client) {
        let mut echo = self.room_state_echo();
        if let Some(event) = echo.recount(|rooms| self.count_unread(client, rooms)) {
            self.emit(event);
        }
    }

    fn count_unread(&self, client: &Client, rooms: &mut [RoomSummary]) {
        let (stale, local) = (&self.inner.stale_counts, &self.inner.local_reads);
        room_state::count_unread(client, stale, local, rooms);
    }

    fn local_reads(&self) -> std::sync::MutexGuard<'_, room_state::LocalReads> {
        self.inner
            .local_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sends empty room lists, on sign-out or before the caches are rebuilt.
    pub(crate) fn emit_no_rooms(&self) {
        let mut echo = self
            .inner
            .room_state_echo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        echo.forget();
        self.emit(CoreEvent::Invites(Vec::new()));
        self.emit(CoreEvent::LeftRooms(Vec::new()));
        self.emit(CoreEvent::Rooms(Vec::new()));
    }

    /// Starts and stops the sync as `requests` say and reports its state.
    async fn run_sync(
        self,
        sync: Arc<SyncService>,
        requests: tokio::sync::mpsc::UnboundedReceiver<crate::sync_state::Request>,
    ) {
        // Subscribe first, then read: a change in between is still delivered.
        let states = sync.state();
        #[cfg(not(test))]
        let hold = crate::sync_state::RUNNING_HOLD;
        #[cfg(test)]
        let hold = *self.inner.running_hold.lock().unwrap();
        crate::sync_state::drive(sync, states, requests, hold, |state| {
            if state == crate::SyncState::Running {
                self.inner.connected.send_replace(());
            }
            self.emit(CoreEvent::Sync(state))
        })
        .await;
    }

    /// Stops the sync of an expired session and reports it. Refreshed tokens
    /// are saved by [`Core::persist_token_refreshes`].
    ///
    /// The SDK reports an unknown token only when the session is gone for good:
    /// there is no refresh token, or the server rejected it. Its sync service
    /// does not notice a rejected refresh token, takes it for a lost connection
    /// and tries again for ever, so it has to be stopped from here.
    ///
    /// `announced` resolves once the UI was told about the session. It forgets
    /// an expiry when it hears of a new one, so none is reported before that.
    async fn watch_session(
        self,
        mut changes: tokio::sync::broadcast::Receiver<SessionChange>,
        sync: SyncControl,
        announced: tokio::sync::oneshot::Receiver<()>,
    ) {
        let mut announced = Some(announced);
        loop {
            match changes.recv().await {
                Ok(SessionChange::UnknownToken(_)) => {
                    // At every report: the first can come from a request made
                    // before the sync was started, which there is nothing to
                    // stop yet. The sync's own requests then report it again.
                    sync.stop().await;
                    if let Some(announced) = announced.take()
                        && announced.await.is_err()
                    {
                        break;
                    }
                    self.emit(CoreEvent::SessionExpired);
                }
                Ok(SessionChange::TokensRefreshed) => {
                    #[cfg(test)]
                    self.inner.token_refreshes.send_modify(|count| *count += 1);
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    }

    /// Leaves the call and stops sync, the watchers and everything else that
    /// uses the session, then hands it over. Shared by logging out and by
    /// switching to another account, which keeps the session.
    async fn stop_session(&self) -> Option<Active> {
        self.leave_call_inner().await;
        self.stop_companion_worker();
        self.stop_phone_worker();
        #[cfg(not(target_family = "wasm"))]
        self.discard_preload().await;
        // While there is still a session to check it against.
        self.write_last_place_now().await;
        let active = self.inner.active.lock().await.take()?;
        #[cfg(target_family = "wasm")]
        self.inner.browser_base.take();
        self.inner.timelines.clear();
        self.inner.threads.close();
        self.inner.thread_watch.clear();
        self.inner.role_tags.clear();
        self.inner.bots.clear();
        self.inner.packs.clear();
        self.inner.retention.clear();
        self.inner.stale_counts.clear();
        self.local_reads().clear();
        self.inner.room_reads.lock().await.clear();
        self.inner.closed_dms.clear();
        self.inner.account_lists.clear().await;
        crate::link_preview::clear_cache();
        self.inner.members.clear();
        self.inner.space_listings.clear();
        self.inner.profiles.clear();
        self.inner.scheduled.clear();
        // Before the tasks are aborted: the one that runs the sync stops it.
        active.sync_control.stop().await;
        for task in &active.tasks {
            task.abort();
        }
        // What one of them has built since then belongs to the old session.
        self.inner.timelines.clear();
        self.reset_call_observation();
        self.reset_encryption();
        self.clear_incoming_calls();
        self.inner.notification_rules.detach();
        Some(active)
    }

    /// Stops the session but keeps it, for the account to be opened again.
    /// Whatever still holds the old client can no longer write to its stores,
    /// which the next one has to itself. `false` when signed out.
    async fn close_session(&self) -> bool {
        let Some(active) = self.stop_session().await else {
            return false;
        };
        #[cfg(not(target_family = "wasm"))]
        if let Err(err) = active.client.pause().await {
            warn!("closing the stores failed: {err}");
        }
        #[cfg(target_family = "wasm")]
        drop(active);
        true
    }

    /// Tells the server the session is over. On failure it carries on as
    /// before.
    async fn end_server_session(&self) -> Result<()> {
        let session = self.inner.active.lock().await.as_ref().map(|active| {
            (
                active.client.clone(),
                active.sync_control.clone(),
                active.stored.session.is_oauth(),
            )
        });
        let Some((client, sync, oauth)) = session else {
            return Ok(());
        };
        // Leaving a call needs the session too.
        self.leave_call_inner().await;
        // A running sync would report the ended session as an expired one.
        sync.stop().await;
        if oauth {
            // Logging out revokes the access token, and issuers ignore the
            // revocation of an expired one. Any request refreshes it first.
            match crate::tasks::time::timeout(REFRESH_BEFORE_LOGOUT, client.whoami()).await {
                Ok(Ok(_)) => {}
                // A rejected refresh: the issuer has ended the session, and
                // there is nothing left to revoke.
                Ok(Err(err @ HttpError::RefreshToken(_))) if server_ended_session(&err) => {
                    return Ok(());
                }
                Ok(Err(err)) => warn!("could not refresh the token before logging out: {err}"),
                Err(_) => warn!("timed out refreshing the token before logging out"),
            }
        }
        // For OAuth sessions this revokes the tokens at the issuer.
        let result = match crate::tasks::time::timeout(LOGOUT_WAIT, client.logout()).await {
            Ok(Ok(())) => Ok(()),
            // The server has ended it already.
            Ok(Err(matrix_sdk::Error::Http(err))) if server_ended_session(&err) => Ok(()),
            Ok(Err(err)) => Err(crate::tasks::error(err)),
            Err(_) => Err(anyhow!("the server did not answer")),
        };
        if let Err(err) = &result {
            warn!("server-side logout failed: {err:#}");
            sync.start().await;
        }
        result
    }

    /// Saves the session (file and OS keychain) on the blocking pool so
    /// slow keychain IPC does not stall Tokio async workers.
    pub(super) async fn save_session(&self, stored: StoredSession) -> Result<()> {
        #[cfg(not(target_family = "wasm"))]
        self.discard_preload().await;
        let pending = self.inner.pending_logout.lock().await;
        if pending.is_some() {
            bail!("Finish signing out before signing in again.");
        }
        let path = self.inner.paths.session_file();
        crate::tasks::task::spawn_blocking(move || session::save(&path, &stored))
            .await
            .map_err(crate::tasks::error)
            .context("saving the session was interrupted")??;
        Ok(())
    }

    async fn remove_session(&self) -> Result<()> {
        let _session = self.inner.session_change.lock().await;
        let mut pending = self.inner.pending_logout.lock().await;
        let store_dir = match pending.as_ref() {
            Some(path) => path,
            None => {
                let Some(active) = self.stop_session().await else {
                    return Ok(());
                };
                pending.insert(active.stored.store_dir)
            }
        };
        let session_path = self.inner.paths.session_file();
        crate::tasks::task::spawn_blocking(move || session::remove(&session_path))
            .await
            .map_err(crate::tasks::error)
            .context("removing the session was interrupted")??;
        // Windows can keep SQLite files locked while SDK workers wind down.
        // Retry before reporting logout so the store isn't left behind.
        let mut retries = if cfg!(windows) { 50 } else { 0 };
        while let Err(err) = crate::tasks::fs::remove_dir_all(store_dir.as_path()).await {
            if err.kind() == std::io::ErrorKind::NotFound {
                break;
            }
            if retries == 0 {
                warn!("failed to delete the store: {err}");
                break;
            }
            retries -= 1;
            crate::tasks::time::sleep(Duration::from_millis(100)).await;
        }
        let _last_place = self.stop_saving_last_place().await;
        for path in self.inner.paths.personal_files() {
            match crate::tasks::fs::remove_file(&path).await {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    warn!("failed to delete {}: {err}", path.display());
                }
                _ => {}
            }
        }
        *pending = None;
        self.emit_no_rooms();
        self.emit(CoreEvent::Session(SessionState::LoggedOut));
        self.inner.is_dnd.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// What the welcome guide remembers for this account.
    pub fn onboarding(&self) -> CoreFuture<crate::Onboarding> {
        let path = self.inner.paths.onboarding_file();
        self.run(async move {
            crate::tasks::task::spawn_blocking(move || crate::Onboarding::load(&path))
                .await
                .map_err(crate::tasks::error)
                .context("reading the welcome guide state was interrupted")
        })
    }

    pub fn edit_onboarding(
        &self,
        change: impl FnOnce(&mut crate::Onboarding) + Send + 'static,
    ) -> CoreFuture<()> {
        let path = self.inner.paths.onboarding_file();
        self.run(async move {
            crate::tasks::task::spawn_blocking(move || crate::Onboarding::edit(&path, change))
                .await
                .map_err(crate::tasks::error)
                .context("saving the welcome guide state was interrupted")??;
            Ok(())
        })
    }

    async fn load_presence(&self) -> PresenceSettings {
        match crate::tasks::fs::read_to_string(self.inner.paths.presence_file()).await {
            Ok(contents) => match serde_json::from_str(&contents) {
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
        let path = self.inner.paths.presence_file();
        let contents = serde_json::to_string(&settings)?;
        crate::tasks::task::spawn_blocking(move || crate::private_file::write(&path, contents))
            .await
            .map_err(crate::tasks::error)??;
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
        .await
        .map_err(crate::tasks::error)?;
    Ok(())
}

async fn publish_dnd_marker(client: &Client, is_dnd: bool) -> Result<()> {
    let event_type = "app.diddy.presence".into();
    let raw: Raw<AnyGlobalAccountDataEventContent> =
        Raw::from_json_string(serde_json::json!({ "version": 1, "dnd": is_dnd }).to_string())?;
    client
        .account()
        .set_account_data_raw(event_type, raw.cast_unchecked())
        .await
        .map_err(crate::tasks::error)?;
    Ok(())
}

/// Connections that are looked at after waking: about as many as opening a room uses at once.
const PROBES: usize = 8;
/// How long a connection may take to show that it still works.
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const PROBE_HEAD_START: Duration = Duration::from_millis(50);

/// Takes the idle connections out of the pool and asks something small over each. The ones that
/// died in the sleep give no error: a request over them only ends when it times out, and then the
/// connection goes. Whatever asks meanwhile gets a new one.
async fn probe_connections(client: Client) {
    let Ok(url) = client.homeserver().join("_matrix/client/versions") else {
        return;
    };
    let http = client.http_client().raw();
    let probes = (0..PROBES).map(|_| http.get(url.clone()).timeout(PROBE_TIMEOUT).send());
    let dead = futures_util::future::join_all(probes)
        .await
        .iter()
        .filter(|answer| answer.is_err())
        .count();
    tracing::debug!(dead, "looked at the connections after waking");
}

/// Case-insensitive string ordering without heap allocations.
pub(crate) fn cmp_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()));
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

/// Most recent activity first, then by name.
pub(crate) fn sort_rooms(rooms: &mut [RoomSummary]) {
    rooms.sort_by(|a, b| {
        b.recency
            .cmp(&a.recency)
            .then_with(|| cmp_ignore_case(&a.name, &b.name))
    });
}

/// Whether anyone but `own` is among the users typing in a room.
fn others_typing(user_ids: &[OwnedUserId], own: Option<&UserId>) -> bool {
    user_ids.iter().any(|user| Some(user.as_ref()) != own)
}

fn changed_mention_rooms(update: &matrix_sdk::sync::RoomUpdates) -> Vec<String> {
    let mut rooms = Vec::new();
    for room_id in update.iter_all_room_ids() {
        if update.joined.get(room_id).is_none_or(|joined| {
            joined.timeline.limited
                || crate::room_settings::has_state_type(
                    &joined.state,
                    &joined.timeline.events,
                    members::is_member_type,
                )
        }) {
            rooms.push(room_id.to_string());
        }
    }
    rooms
}

/// The mention data changed by updates that are taken in one go: told in one
/// event, not one per update.
#[derive(Default)]
struct MentionChanges {
    rooms: BTreeSet<String>,
    /// Updates were missed, so any room may have changed.
    all: bool,
}

impl MentionChanges {
    fn take(&mut self, update: &matrix_sdk::sync::RoomUpdates) {
        self.rooms.extend(changed_mention_rooms(update));
    }

    fn missed(&mut self) {
        self.all = true;
    }

    /// `None` when there is nothing to tell.
    fn into_event(self) -> Option<CoreEvent> {
        let rooms = if self.all {
            None
        } else if self.rooms.is_empty() {
            return None;
        } else {
            Some(self.rooms.into_iter().collect())
        };
        Some(CoreEvent::MentionDataChanged(rooms))
    }
}

/// Makes `reads` read the rooms again whose state a sync response may have
/// changed, and drops cached role tags, thread lists and timeline caches
/// touched by the update.
fn forget_rooms(
    reads: &mut room_state::RoomReads,
    role_tags: &crate::room_settings::RoleTagCache,
    thread_watch: &thread_unread::ThreadWatch,
    timelines: &timelines::Timelines,
    update: &matrix_sdk::sync::RoomUpdates,
) {
    for room_id in update.iter_all_room_ids() {
        let joined = update.joined.get(room_id);
        let unchanged = joined.is_some_and(|joined| !room_state::state_may_have_changed(joined));
        if !unchanged {
            reads.forget(room_id);
            timelines.forget_read(room_id);
        }
        match joined {
            Some(joined) => {
                if joined.timeline.limited
                    || crate::room_settings::brings_role_tags(
                        &joined.state,
                        &joined.timeline.events,
                    )
                {
                    role_tags.invalidate(room_id);
                }
                if joined.timeline.limited
                    || thread_unread::brings_thread_reply(&joined.timeline.events)
                {
                    thread_watch.invalidate_room(room_id);
                }
            }
            None => {
                role_tags.invalidate(room_id);
                thread_watch.invalidate_room(room_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mention_changes_include_state_timeline_and_gaps() {
        use matrix_sdk::deserialized_responses::TimelineEvent;
        use matrix_sdk::ruma::{room_id, serde::Raw};
        use matrix_sdk::sync::{RoomUpdates, State};

        let mut updates = RoomUpdates::default();
        let a = room_id!("!a:x");
        let b = room_id!("!b:x");
        let member = r#"{"type":"m.room.member","state_key":"@a:x"}"#;
        let message = r#"{"type":"m.room.message"}"#;
        let timeline = |json: &str| {
            TimelineEvent::from_plaintext(Raw::from_json_string(json.to_owned()).unwrap())
        };
        updates
            .joined
            .entry(a.to_owned())
            .or_default()
            .timeline
            .events
            .push(timeline(message));
        assert!(changed_mention_rooms(&updates).is_empty());
        updates
            .joined
            .entry(b.to_owned())
            .or_default()
            .timeline
            .events
            .push(timeline(member));
        assert_eq!(changed_mention_rooms(&updates), [b.as_str()]);
        updates.joined.get_mut(b).unwrap().timeline.events.clear();
        updates.joined.get_mut(b).unwrap().state =
            State::After(vec![Raw::from_json_string(member.to_owned()).unwrap()]);
        assert_eq!(changed_mention_rooms(&updates), [b.as_str()]);
        updates.joined.remove(b);
        updates.joined.get_mut(a).unwrap().timeline.limited = true;
        assert_eq!(changed_mention_rooms(&updates), [a.as_str()]);
    }

    #[test]
    fn mention_changes_of_several_updates_are_one_event() {
        use matrix_sdk::ruma::{OwnedRoomId, RoomId};
        use matrix_sdk::sync::RoomUpdates;

        let limited = |room: &str| {
            let mut updates = RoomUpdates::default();
            let room: OwnedRoomId = RoomId::parse(room).unwrap();
            updates.joined.entry(room).or_default().timeline.limited = true;
            updates
        };
        let told = |changes: MentionChanges| match changes.into_event() {
            Some(CoreEvent::MentionDataChanged(rooms)) => Some(rooms),
            None => None,
            Some(_) => panic!("another event"),
        };

        let mut changes = MentionChanges::default();
        changes.take(&RoomUpdates::default());
        assert_eq!(told(changes), None);

        let mut changes = MentionChanges::default();
        for room in ["!b:x", "!a:x", "!b:x"] {
            changes.take(&limited(room));
        }
        assert_eq!(
            told(changes),
            Some(Some(vec!["!a:x".to_owned(), "!b:x".to_owned()]))
        );

        // Any room may have been in a missed update, whatever came around it.
        let mut changes = MentionChanges::default();
        changes.take(&limited("!a:x"));
        changes.missed();
        changes.take(&limited("!b:x"));
        assert_eq!(told(changes), Some(None));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn updates_taken_after_the_wait_change_mentions_too() {
        use serde_json::json;
        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        let watcher = core.spawn(core.clone().watch_rooms(client.clone()));
        let next = async || {
            tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("mention changes missing")
                .unwrap()
        };
        // The watcher listens once it sends the room list.
        while !matches!(next().await, CoreEvent::Rooms(_)) {}

        let rooms = ["!a:localhost", "!b:localhost", "!c:localhost"];
        // The watcher needs this lock for every update, so it cannot take all
        // three one by one: at least two are left for after its wait.
        let reads = core.inner.room_reads.lock().await;
        for (batch, room) in rooms.iter().enumerate() {
            let response = json!({"next_batch": batch.to_string(), "rooms": {"join": {
                *room: {"timeline": {"events": [{
                    "type": "m.room.member", "state_key": "@ann:localhost",
                    "sender": "@ann:localhost", "event_id": format!("$join{batch}"),
                    "origin_server_ts": 1, "content": {"membership": "join"}
                }]}}
            }}});
            sync_once(&server, &client, response).await;
        }
        drop(reads);

        let mut missing = BTreeSet::from(rooms.map(str::to_owned));
        while !missing.is_empty() {
            if let CoreEvent::MentionDataChanged(changed) = next().await {
                for room in changed.expect("nothing was missed") {
                    missing.remove(&room);
                }
            }
        }
        watcher.abort();
    }

    /// Passphrases of the shape `random_string(32)` makes.
    const STORE_PASSPHRASE: &str = "q7ZbT0xKc4VnR2mYwE9sLhJ6dGfA3uPi";
    const OTHER_PASSPHRASE: &str = "Hk2WvN8rXeB5yTq1ZsMj7CgUo4DaLf9P";

    #[test]
    fn random_store_passphrases_are_keys() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD_NO_PAD;

        let random = (0..1_000).map(|_| session::random_string(32));
        for passphrase in random.chain([STORE_PASSPHRASE.into(), OTHER_PASSPHRASE.into()]) {
            let key = random_store_key(&passphrase).unwrap();
            // The SDK opens an old store with this text.
            assert_eq!(STANDARD_NO_PAD.encode(key), passphrase);
        }
    }

    #[test]
    fn other_store_passphrases_stay_passphrases() {
        for passphrase in [
            "",
            "pass",
            "right",
            "correct horse battery staple",
            // 31, 33 and 36 characters.
            &STORE_PASSPHRASE[1..],
            &format!("{STORE_PASSPHRASE}A"),
            &format!("{STORE_PASSPHRASE}AAAA"),
            // 32, but not only letters and digits.
            "q7ZbT0xKc4VnR2mYwE9sLhJ6dGfA3u+/",
            "q7ZbT0xKc4VnR2mYwE9sLhJ6dGfA3u==",
            "q7ZbT0xKc4VnR2mY-E9sLhJ6dGfA3u_i",
            "q7ZbT0xKc4VnR2mYwE9sLhJ6dGfA3uä",
        ] {
            assert_eq!(random_store_key(passphrase), None, "{passphrase}");
        }
    }

    #[allow(clippy::disallowed_methods)]
    #[tokio::test(flavor = "multi_thread")]
    async fn stores_of_previous_versions_open_and_then_take_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        // Written by the SDK's builder, as in previous versions.
        let old_config =
            || matrix_sdk::SqliteStoreConfig::new(path).passphrase(Some(STORE_PASSPHRASE));
        Client::builder()
            .homeserver_url("http://127.0.0.1:1")
            .sqlite_store_with_config_and_cache_path(old_config(), None::<&Path>)
            .build()
            .await
            .unwrap();
        let open = |passphrase| {
            open_stores(
                path,
                passphrase,
                true,
                CrossProcessLockConfig::SingleProcess,
            )
        };
        // The wrong one neither opens the stores nor changes them.
        assert!(open(OTHER_PASSPHRASE).await.is_err());
        // The first time rewrites the ciphers, the second finds them rewritten.
        for _ in 0..2 {
            drop(open(STORE_PASSPHRASE).await.unwrap());
        }
        assert!(open(OTHER_PASSPHRASE).await.is_err());
        // None of the four is left that still takes the passphrase, and its hashing.
        let old = old_config();
        assert!(SqliteStateStore::open_with_config(&old).await.is_err());
        assert!(SqliteCryptoStore::open_with_config(&old).await.is_err());
        assert!(SqliteEventCacheStore::open_with_config(&old).await.is_err());
        assert!(SqliteMediaStore::open_with_config(&old).await.is_err());
    }

    #[allow(clippy::disallowed_methods)]
    #[tokio::test(flavor = "multi_thread")]
    async fn stores_with_another_kind_of_passphrase_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let open = |passphrase| {
            open_stores(
                dir.path(),
                passphrase,
                true,
                CrossProcessLockConfig::SingleProcess,
            )
        };
        drop(open("right").await.unwrap());
        assert!(open("right").await.is_ok());
        assert!(open("wrong").await.is_err());
    }

    /// Every store is opened on a blocking thread that waits for other blocking threads. With
    /// too few of them all accounts wait for each other, and the app never gets past its start.
    #[test]
    fn all_accounts_open_their_stores_at_the_same_time() {
        let accounts = 1 + crate::accounts::MAX_BACKGROUND_ACCOUNTS;
        let dirs: Vec<_> = (0..accounts)
            .map(|_| tempfile::tempdir().unwrap())
            .collect();
        let runtime = SharedRuntime::new(Some(crate::accounts::FOREGROUND_WORKERS)).unwrap();
        let (opened, results) = std::sync::mpsc::channel();
        for dir in &dirs {
            let (path, opened) = (dir.path().to_owned(), opened.clone());
            runtime.spawn(async move {
                let lock = CrossProcessLockConfig::SingleProcess;
                let stores = open_stores(&path, STORE_PASSPHRASE, false, lock).await;
                let _ = opened.send(stores.map(drop));
            });
        }
        for _ in 0..accounts {
            let stores = results.recv_timeout(std::time::Duration::from_secs(60));
            stores.expect("the accounts wait for each other").unwrap();
        }
    }

    #[allow(clippy::disallowed_methods)]
    #[tokio::test(flavor = "multi_thread")]
    async fn stores_created_in_parallel_still_open_with_the_sdk_builder() {
        let dir = tempfile::tempdir().unwrap();
        let lock = CrossProcessLockConfig::SingleProcess;
        drop(
            open_stores(dir.path(), STORE_PASSPHRASE, true, lock.clone())
                .await
                .unwrap(),
        );
        Client::builder()
            .cross_process_store_config(lock)
            .homeserver_url("http://127.0.0.1:1")
            .sqlite_store_with_config_and_cache_path(
                store_config(dir.path(), STORE_PASSPHRASE),
                None::<&Path>,
            )
            .build()
            .await
            .unwrap();
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn only_event_cache_uses_normal_synchronous() {
        assert_eq!(
            store_synchronous(SqliteStoreKind::EventCache),
            Synchronous::Normal
        );
        assert_eq!(store_synchronous(SqliteStoreKind::State), Synchronous::Full);
        assert_eq!(store_synchronous(SqliteStoreKind::Media), Synchronous::Full);
        assert_eq!(
            store_synchronous(SqliteStoreKind::Crypto),
            Synchronous::Full
        );

        for (on_screen, expected_pool, expected_cache) in [
            (true, STORE_CONNECTIONS, STORE_CACHE),
            (false, BACKGROUND_STORE_CONNECTIONS, BACKGROUND_STORE_CACHE),
        ] {
            let configs = session_store_configs(Path::new("store"), "pass", on_screen);
            for (name, config, expected_sync) in [
                ("state", &configs.state, "synchronous: Full"),
                ("events", &configs.events, "synchronous: Normal"),
                ("media", &configs.media, "synchronous: Full"),
                ("crypto", &configs.crypto, "synchronous: Full"),
            ] {
                let debug = format!("{config:?}");
                assert!(
                    debug.contains(expected_sync),
                    "{name} (on_screen={on_screen}): {debug}"
                );
                assert!(
                    debug.contains(&format!("max_size: {expected_pool}")),
                    "{name} (on_screen={on_screen}): {debug}"
                );
                assert!(
                    debug.contains(&format!("cache_size: {expected_cache}")),
                    "{name} (on_screen={on_screen}): {debug}"
                );
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::disallowed_methods)]
    #[tokio::test(flavor = "multi_thread")]
    async fn stores_persist_across_close_and_reopen() {
        use matrix_sdk::deserialized_responses::TimelineEvent;
        use matrix_sdk::media::{MediaFormat, MediaRequestParameters};
        use matrix_sdk::ruma::events::AnySyncTimelineEvent;
        use matrix_sdk::ruma::events::room::MediaSource;
        use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
        use matrix_sdk::ruma::{mxc_uri, room_id};
        use matrix_sdk_base::linked_chunk::{ChunkIdentifier, LinkedChunkId, Position, Update};
        use matrix_sdk_base::media::store::IgnoreMediaRetentionPolicy;
        use matrix_sdk_base::store::{RoomLoadSettings, StateChanges};
        use matrix_sdk_base::{RoomInfo, RoomState};

        let dir = tempfile::tempdir().unwrap();
        let lock = CrossProcessLockConfig::SingleProcess;
        let room = room_id!("!persisted:example.org");
        let media_request = MediaRequestParameters {
            source: MediaSource::Plain(mxc_uri!("mxc://example.org/avatar").to_owned()),
            format: MediaFormat::File,
        };
        let media_bytes = b"cached-avatar-bytes".to_vec();
        let raw_event: Raw<AnySyncTimelineEvent> = Raw::from_json(
            serde_json::value::to_raw_value(&serde_json::json!({
                "type": "m.room.message",
                "event_id": "$persisted_ev:example.org",
                "sender": "@alice:example.org",
                "origin_server_ts": 1_700_000_000_000u64,
                "content": RoomMessageEventContent::text_plain("hello after reopen"),
            }))
            .unwrap(),
        );

        // Write through the event cache (Synchronous::Normal) and the state and
        // media stores (Synchronous::Full), exercise a cached media read (which
        // commits a `last_access` update), then close cleanly.
        {
            let stores = open_stores(dir.path(), "pass", true, lock.clone())
                .await
                .unwrap();
            let client = Client::builder()
                .cross_process_store_config(lock.clone())
                .homeserver_url("http://127.0.0.1:1")
                .store_config(stores)
                .build()
                .await
                .unwrap();

            let mut changes = StateChanges::default();
            changes.add_room(RoomInfo::new(room, RoomState::Joined));
            client.state_store().save_changes(&changes).await.unwrap();

            {
                let events = client.event_cache_store().lock().await.unwrap();
                events
                    .as_clean()
                    .unwrap()
                    .handle_linked_chunk_updates(
                        LinkedChunkId::Room(room),
                        vec![
                            Update::NewItemsChunk {
                                previous: None,
                                new: ChunkIdentifier::new(0),
                                next: None,
                            },
                            Update::PushItems {
                                at: Position::new(ChunkIdentifier::new(0), 0),
                                items: vec![TimelineEvent::from_plaintext(raw_event)],
                            },
                        ],
                    )
                    .await
                    .unwrap();
            }

            {
                let media = client.media_store().lock().await.unwrap();
                media
                    .add_media_content(
                        &media_request,
                        media_bytes.clone(),
                        IgnoreMediaRetentionPolicy::No,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    media
                        .get_media_content(&media_request)
                        .await
                        .unwrap()
                        .as_deref(),
                    Some(media_bytes.as_slice())
                );
            }

            client.pause().await.unwrap();
        }

        // Reopen all stores (including background configuration) and verify all
        // committed state, events, and media remain intact.
        {
            let stores = open_stores(dir.path(), "pass", false, lock.clone())
                .await
                .unwrap();
            let client = Client::builder()
                .cross_process_store_config(lock)
                .homeserver_url("http://127.0.0.1:1")
                .store_config(stores)
                .build()
                .await
                .unwrap();

            let infos = client
                .state_store()
                .get_room_infos(&RoomLoadSettings::All)
                .await
                .unwrap();
            assert_eq!(infos.len(), 1);
            assert_eq!(infos[0].room_id(), room);

            let events = client.event_cache_store().lock().await.unwrap();
            let chunks = events
                .as_clean()
                .unwrap()
                .load_all_chunks(LinkedChunkId::Room(room))
                .await
                .unwrap();
            assert_eq!(chunks.len(), 1);

            let got_media = client
                .media_store()
                .lock()
                .await
                .unwrap()
                .get_media_content(&media_request)
                .await
                .unwrap();
            assert_eq!(got_media.as_deref(), Some(media_bytes.as_slice()));
        }
    }

    #[test]
    fn a_full_event_of_nested_html_is_sanitized_on_the_runtime() {
        use matrix_sdk::ruma::events::room::message::FormattedBody;
        use matrix_sdk::ruma::html::{HtmlSanitizerMode, RemoveReplyFallback};

        let runtime = SharedRuntime::new(Some(1)).unwrap();
        // A full event, and far more than a server may send. Fewer `<ul>`: the
        // parser takes quadratic time for them.
        for (open, count) in [
            ("<b>", (64 << 10) / 3),
            ("<b>", (10 << 20) / 3),
            ("<blockquote>", (10 << 20) / 12),
            ("<ul>", 5_000),
        ] {
            // As the timeline does it. Too little stack aborts the test run.
            let sanitize = runtime.spawn(async move {
                let mut body = FormattedBody::html(open.repeat(count));
                body.sanitize_html(HtmlSanitizerMode::Compat, RemoveReplyFallback::Yes);
                body.body
            });
            let body = runtime.handle().block_on(sanitize).unwrap();
            assert!(body.starts_with(&open.repeat(2)), "{open}");
            assert!(body.len() < 4 << 10, "{open}: {}", body.len());
        }
    }

    /// A sync response that brings or changes the invite to `!inv:localhost`.
    fn invited(sender: &str, name: Option<&str>, display_name: &str) -> serde_json::Value {
        use serde_json::json;
        let event = |kind: &str, key: &str, content: serde_json::Value| json!({"type": kind, "state_key": key, "sender": sender, "content": content});
        let mut events = vec![
            event(
                "m.room.member",
                sender,
                json!({"membership": "join", "displayname": display_name,
                    "avatar_url": format!("mxc://localhost/{display_name}")}),
            ),
            event(
                "m.room.member",
                "@example:localhost",
                json!({"membership": "invite", "is_direct": name.is_none()}),
            ),
        ];
        if let Some(name) = name {
            events.push(event("m.room.name", "", json!({"name": name})));
        }
        // The SDK skips a response with the token of the last one.
        let token = format!("{sender} {name:?} {display_name}");
        json!({"next_batch": token, "rooms": {"invite": {
            "!inv:localhost": {"invite_state": {"events": events}}
        }}})
    }

    async fn sync_once(
        server: &matrix_sdk::test_utils::mocks::MatrixMockServer,
        client: &Client,
        response: serde_json::Value,
    ) {
        let _guard = server.mock_sync().ok_json(response).mount_as_scoped().await;
        client.sync_once(Default::default()).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_list_has_the_times_and_the_next_one_the_words() {
        use matrix_sdk::latest_events::LatestEventValue;
        use serde_json::json;
        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = matrix_sdk::ruma::room_id!("!group:localhost");
        let synced = |batch: &str, events: serde_json::Value| {
            json!({"next_batch": batch, "rooms": {"join":
                {"!group:localhost": {"timeline": {"events": events}}}}})
        };
        sync_once(&server, &client, synced("1", json!([]))).await;
        let latest_events = client.latest_events().await.unwrap();
        latest_events.listen_to_room(room_id).await.unwrap();
        let message = json!([{"type": "m.room.message", "event_id": "$1",
            "sender": "@ann:localhost", "origin_server_ts": 120_000,
            "content": {"msgtype": "m.text", "body": "hello"}}]);
        sync_once(&server, &client, synced("2", message)).await;
        let room = client.get_room(room_id).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while matches!(room.latest_event(), LatestEventValue::None) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("no latest event");

        let dir = tempfile::tempdir().unwrap();
        let (core, events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        core.emit_first_room_state(&client).await;
        let lists: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                CoreEvent::Rooms(rooms) => rooms[0].latest.clone(),
                _ => None,
            })
            .map(|latest| (latest.at_ms, latest.text.clone()))
            .collect();
        // The same time in both, so a phone orders its rows the same.
        let text = |text: &str| crate::PreviewText::Written(text.into());
        assert_eq!(lists, [(120_000, text("")), (120_000, text("hello"))]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_invite_is_read_once_until_an_update_forgets_it() {
        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        sync_once(
            &server,
            &client,
            invited("@ann:localhost", Some("Tea"), "Ann"),
        )
        .await;
        let mut reads = room_state::RoomReads::default();
        let name = async |reads: &mut room_state::RoomReads| {
            let all = room_state::Previews::All;
            let state = room_state::load(&client, reads, &RetentionCache::default(), all).await;
            state.invites[0].name.clone()
        };
        assert_eq!(name(&mut reads).await, "Tea");
        let mut updates = client.subscribe_to_all_room_updates();
        sync_once(
            &server,
            &client,
            invited("@ann:localhost", Some("Coffee"), "Ann"),
        )
        .await;
        // Without the update nothing is read again.
        assert_eq!(name(&mut reads).await, "Tea");
        forget_rooms(
            &mut reads,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &updates.recv().await.unwrap(),
        );
        assert_eq!(name(&mut reads).await, "Coffee");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_or_retracted_invite_shows() {
        let server = matrix_sdk::test_utils::mocks::MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        sync_once(&server, &client, invited("@ann:localhost", None, "Ann")).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        let watcher = core.spawn(core.clone().watch_rooms(client.clone()));
        let next = async || loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .expect("no new invites")
                .unwrap();
            if let CoreEvent::Invites(invites) = event {
                return invites
                    .into_iter()
                    .map(|invite| {
                        (
                            invite.inviter_id.unwrap_or_default(),
                            invite.inviter_name.unwrap_or_default(),
                            invite.avatar_url.unwrap_or_default(),
                        )
                    })
                    .collect::<Vec<_>>();
            }
        };
        let from = |user: &str, name: &str| {
            vec![(
                user.to_owned(),
                name.to_owned(),
                format!("mxc://localhost/{name}"),
            )]
        };
        assert_eq!(next().await, from("@ann:localhost", "Ann"));
        // The inviter has another name and avatar.
        sync_once(&server, &client, invited("@ann:localhost", None, "Anna")).await;
        assert_eq!(next().await, from("@ann:localhost", "Anna"));
        // Someone else invites again.
        sync_once(&server, &client, invited("@bob:localhost", None, "Bob")).await;
        assert_eq!(next().await, from("@bob:localhost", "Bob"));
        // Retracted.
        sync_once(
            &server,
            &client,
            serde_json::json!({"next_batch": "gone", "rooms": {"leave": {
                "!inv:localhost": {"timeline": {"events": [{
                    "type": "m.room.member", "state_key": "@example:localhost",
                    "sender": "@bob:localhost", "event_id": "$gone", "origin_server_ts": 1,
                    "content": {"membership": "leave"}
                }]}}
            }}}),
        )
        .await;
        assert_eq!(next().await, []);
        // A new invitation to the same room must not reuse the previous sender.
        sync_once(&server, &client, invited("@cee:localhost", None, "Cee")).await;
        assert_eq!(next().await, from("@cee:localhost", "Cee"));
        watcher.abort();
    }

    #[test]
    fn only_someone_else_typing_counts() {
        let me = matrix_sdk::ruma::owned_user_id!("@me:example.org");
        let them = matrix_sdk::ruma::owned_user_id!("@them:example.org");
        assert!(!others_typing(&[], Some(&me)));
        assert!(!others_typing(std::slice::from_ref(&me), Some(&me)));
        assert!(others_typing(&[me.clone(), them.clone()], Some(&me)));
        assert!(others_typing(&[them], None));
    }

    fn room(name: &str, recency: Option<u64>) -> RoomSummary {
        RoomSummary {
            id: format!("!{name}:example.org"),
            name: name.into(),
            alias: None,
            is_direct: false,
            unread_notifications: 0,
            unread_highlights: 0,
            recency,
            parent_space_ids: Vec::new(),
            dm_user_id: None,
            dm_display_name: None,
            dm_avatar_url: None,
            avatar_url: None,
            notification_level: Default::default(),
            topic: None,
            member_count: 0,
            is_encrypted: false,
            is_public: false,
            is_call_room: false,
            is_favourite: false,
            is_closed: false,
            is_replaced: false,
            latest: None,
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

    #[test]
    fn cmp_ignore_case_matches_ascii_and_unicode() {
        use std::cmp::Ordering;
        assert_eq!(cmp_ignore_case("Alpha", "alpha"), Ordering::Equal);
        assert_eq!(cmp_ignore_case("Alpha", "beta"), Ordering::Less);
        assert_eq!(cmp_ignore_case("Übung", "übung"), Ordering::Equal);
    }
}
