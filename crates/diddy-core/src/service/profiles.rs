//! Reads and writes profiles over Matrix. The format is in
//! [`crate::profile`]; who sees the own one, and why the account data is the
//! truth, in [`crate::profile::sharing`].
//!
//! Everybody's Diddy profile and badges are fields of their global Matrix
//! profile, so one request per person brings all of it. Only a badge somebody
//! else gave takes a look at the giver's profile.

mod badges;
mod contacts;
mod publish;

use diddy_i18n::t;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};
use web_time::Instant;

use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt as _;
use matrix_sdk::Client;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::{
    UserId,
    api::client::{presence::get_presence, profile::get_profile},
    api::error::ErrorKind,
};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tracing::{debug, warn};

use super::{Core, CoreFuture};
use crate::events::{CoreEvent, UserPresence};
use crate::presence::Presence;
use crate::profile::badges::{Badges, own_badges};
use crate::profile::contacts::{KnownKeys, sealed_with};
use crate::profile::sharing::{ProfileSharing, Published, SHARING_EVENT, Shared};
use crate::profile::{
    self, AvatarUpdate, DiddyProfile, ImageUpload, MAX_CONTENT_CHARS, OWN_PROFILE_EVENT,
    OwnProfile, PROFILE_FIELD, PROFILE_TTL, ProfileCache, ProfileStatus, ProfileUpdate,
    UserProfile,
};

/// What a profile says about badges it gave changes rarely.
const GIVER_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
const MAX_CACHED_GIVERS: usize = 512;

/// Which of those waiting gets the next free slot.
#[derive(Clone, Copy)]
enum Order {
    /// Who asked last, as their row is the most likely to still be on screen.
    /// The others are served when no newer one waits.
    NewestFirst,
    Arrival,
}

/// Lets a bounded number of requests run at a time, the others wait in [`Order`].
struct Slots(Arc<std::sync::Mutex<Queue>>);

struct Queue {
    order: Order,
    free: usize,
    /// In the order they came. Empty while a slot is free.
    waiting: VecDeque<oneshot::Sender<Slot>>,
}

/// One of the [`Slots`]; dropping it passes it on.
struct Slot(Option<Arc<std::sync::Mutex<Queue>>>);

impl Slots {
    fn new(limit: usize, order: Order) -> Self {
        Self(Arc::new(std::sync::Mutex::new(Queue {
            order,
            free: limit,
            waiting: VecDeque::new(),
        })))
    }

    /// Waits for a slot. Dropping the future gives up the place.
    async fn acquire(&self) -> Result<Slot, oneshot::error::RecvError> {
        let turn = {
            let mut queue = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if queue.free > 0 {
                queue.free -= 1;
                return Ok(Slot(Some(self.0.clone())));
            }
            let (sender, turn) = oneshot::channel();
            queue.waiting.push_back(sender);
            turn
        };
        turn.await
    }

    #[cfg(test)]
    fn available_permits(&self) -> usize {
        self.0.lock().unwrap().free
    }

    #[cfg(test)]
    fn try_acquire_many(&self, count: u32) -> Option<Vec<Slot>> {
        let mut queue = self.0.lock().unwrap();
        queue.free = queue.free.checked_sub(count as usize)?;
        Some((0..count).map(|_| Slot(Some(self.0.clone()))).collect())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let Some(shared) = self.0.take() else {
            return;
        };
        loop {
            let next = {
                let mut queue = shared.lock().unwrap_or_else(PoisonError::into_inner);
                let next = match queue.order {
                    Order::NewestFirst => queue.waiting.pop_back(),
                    Order::Arrival => queue.waiting.pop_front(),
                };
                if next.is_none() {
                    queue.free += 1;
                }
                next
            };
            let Some(next) = next else {
                return;
            };
            // A slot sent to a waiter that is dropped before taking it passes
            // itself on.
            match next.send(Slot(Some(shared.clone()))) {
                Ok(()) => return,
                // It gave up before; this one goes to the next.
                Err(mut unsent) => unsent.0 = None,
            }
        }
    }
}

/// Looking at the givers of badges must not block other users' profiles.
struct ProfileLoads {
    matrix: Slots,
    extra: Slots,
}

impl ProfileLoads {
    fn new(limit: usize, order: Order) -> Self {
        Self {
            matrix: Slots::new(limit, order),
            extra: Slots::new(limit, order),
        }
    }
}

type GiverCache = HashMap<String, (Instant, Arc<Badges>)>;

/// Per-session profile state, owned by the core. Cleared on logout.
pub(crate) struct Profiles {
    cache: std::sync::Mutex<ProfileCache>,
    /// The badge fields seen, by person.
    givers: std::sync::Mutex<GiverCache>,
    // Keep a card or a refresh after an edit out of the queue of rows
    // scrolled past. Both queues are bounded. Every request gets its turn: the
    // UI does not ask again until its cache entry expires.
    rows: ProfileLoads,
    refreshes: ProfileLoads,
    /// Held while the own profile is read, changed, written back and published.
    writing: AsyncMutex<()>,
    /// What the public fields were made from last.
    source: std::sync::Mutex<Option<publish::Source>>,
    /// Held while a key of somebody's profile is added to the stored ones.
    keeping_keys: AsyncMutex<()>,
    /// The profile keys we asked for, and who asked us.
    asked: contacts::Recently,
    answered: contacts::Recently,
    /// See [`Core::profile_sharing`].
    sharing: std::sync::Mutex<Option<ProfileSharing>>,
    /// Asks [`Core::keep_own_profile_published`] to publish.
    publish: tokio::sync::Notify,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            cache: Default::default(),
            givers: Default::default(),
            rows: ProfileLoads::new(4, Order::NewestFirst),
            refreshes: ProfileLoads::new(2, Order::Arrival),
            writing: Default::default(),
            source: Default::default(),
            keeping_keys: Default::default(),
            asked: Default::default(),
            answered: Default::default(),
            sharing: Default::default(),
            publish: Default::default(),
        }
    }
}

impl Profiles {
    /// Drops what is kept for when it is asked for again, because nobody looks
    /// at the app. Profiles on their way still arrive: the signed-in user's is
    /// asked for once at the start, and the app may start with nobody looking.
    pub(crate) fn release_memory(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.forget_known();
        }
        self.forget_givers();
    }

    /// Drops cached profiles, also those on their way, when moving an account to
    /// the background.
    pub(crate) fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
        self.forget_givers();
    }

    pub(crate) fn clear(&self) {
        self.clear_cache();
        self.asked.clear();
        self.answered.clear();
        if let Ok(mut source) = self.source.lock() {
            *source = None;
        }
        if let Ok(mut sharing) = self.sharing.lock() {
            *sharing = None;
        }
    }

    fn forget_givers(&self) {
        if let Ok(mut givers) = self.givers.lock() {
            givers.clear();
        }
    }

    fn fresh(&self, user_id: &str) -> Option<UserProfile> {
        let cache = self.cache.lock().ok()?;
        cache.fresh(user_id, Instant::now(), PROFILE_TTL).cloned()
    }

    fn store(&self, profile: UserProfile) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(profile, Instant::now());
        }
    }

    fn invalidate(&self, user_id: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.invalidate(user_id);
        }
    }

    fn begin(&self, user_id: &str, force: bool) -> Option<u64> {
        self.cache.lock().ok()?.begin_fetch(user_id, force)
    }

    /// `false` if the result of this fetch is outdated.
    fn end(&self, user_id: &str, ticket: u64) -> bool {
        self.cache
            .lock()
            .is_ok_and(|mut cache| cache.end_fetch(user_id, ticket))
    }

    /// The badge field of `user_id`, seen a moment ago.
    fn giver(&self, user_id: &str) -> Option<Arc<Badges>> {
        let givers = self.givers.lock().ok()?;
        let (at, badges) = givers.get(user_id)?;
        (at.elapsed() < GIVER_TTL).then(|| badges.clone())
    }

    fn saw_giver(&self, user_id: &str, badges: Arc<Badges>) {
        if let Ok(mut givers) = self.givers.lock() {
            givers.retain(|_, (at, _)| at.elapsed() < GIVER_TTL);
            if givers.len() < MAX_CACHED_GIVERS || givers.contains_key(user_id) {
                givers.insert(user_id.to_owned(), (Instant::now(), badges));
            }
        }
    }
}

use crate::retention::now_ms;

/// How long to wait before looking whether the server has said the signed-in
/// user's name and picture, after `tries` requests of our own.
fn own_profile_wait(tries: u32) -> std::time::Duration {
    std::time::Duration::from_secs((5 << tries.min(6)).min(5 * 60))
}

impl Core {
    /// Loads a user's profile and sends it as [`CoreEvent::Profile`]. A fresh
    /// cached copy is re-sent without asking the server. A forced request
    /// skips both the cache and the queue for list rows.
    /// Failures degrade to what is known (at worst just the user id), so a
    /// server without profile support never blocks the UI.
    pub fn request_profile(&self, user_id: String, force: bool) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let profiles = &core.inner.profiles;
            if force {
                profiles.invalidate(&user_id);
            } else if let Some(profile) = profiles.fresh(&user_id) {
                core.emit(CoreEvent::Profile {
                    preview: false,
                    user_id,
                    profile: Arc::new(profile),
                });
                return Ok(());
            }
            // Another request is already on its way and will send the event.
            let Some(ticket) = profiles.begin(&user_id, force) else {
                return Ok(());
            };
            // Release the in-flight slot even if the task is cancelled mid-await.
            struct InflightGuard<'a> {
                profiles: &'a Profiles,
                user_id: String,
                ticket: u64,
                done: bool,
            }
            impl Drop for InflightGuard<'_> {
                fn drop(&mut self) {
                    if !self.done {
                        self.profiles.end(&self.user_id, self.ticket);
                    }
                }
            }
            let mut guard = InflightGuard {
                profiles,
                user_id: user_id.clone(),
                ticket,
                done: false,
            };
            let loads = if force {
                &profiles.refreshes
            } else {
                &profiles.rows
            };
            let result = core.load_profile(&user_id, ticket, loads).await;
            guard.done = true;
            if !profiles.end(&user_id, ticket) {
                return Ok(());
            }
            let profile = result?;
            profiles.store(profile.clone());
            core.emit(CoreEvent::Profile {
                preview: false,
                user_id,
                profile: Arc::new(profile),
            });
            Ok(())
        })
    }

    /// Asks for the signed-in user's profile until the server has said their
    /// name and picture. The UI asks once on signing in; if that fails (a busy
    /// server, no network) nothing else would, and the account panel kept the
    /// initials until the next start.
    pub(super) async fn ask_for_own_profile(self, user_id: String) {
        for tries in 0.. {
            crate::tasks::time::sleep(own_profile_wait(tries)).await;
            let profiles = &self.inner.profiles;
            if profiles
                .fresh(&user_id)
                .is_some_and(|profile| profile.matrix_loaded)
            {
                return;
            }
            profiles.invalidate(&user_id);
            // Does nothing while a request is on its way.
            if let Err(err) = self.request_profile(user_id.clone(), false).await {
                debug!("asking for the own profile again failed: {err:#}");
            }
        }
    }

    /// [`Self::request_presence`] of several people, a few at a time: with
    /// hundreds of direct chats, asking for all at once would hold up every
    /// other request of the start.
    ///
    /// Returns the people whose presence the server does not tell.
    pub fn request_presences(&self, user_ids: Vec<String>) -> CoreFuture<Vec<String>> {
        const AT_ONCE: usize = 4;
        let core = self.clone();
        self.run(async move {
            let refused = futures_util::stream::iter(user_ids)
                .map(|user_id| {
                    let request = core.fetch_presence(user_id.clone());
                    async move {
                        match request.await {
                            Ok(told) => (!told).then_some(user_id),
                            Err(err) => {
                                debug!("no presence: {err:#}");
                                None
                            }
                        }
                    }
                })
                .buffer_unordered(AT_ONCE)
                .filter_map(std::future::ready)
                .collect()
                .await;
            Ok(refused)
        })
    }

    /// Asks for another user's presence and sends it as
    /// [`CoreEvent::Presence`]; sliding sync does not deliver presence. Many
    /// servers have it disabled or hide it, then this fails.
    pub fn request_presence(&self, user_id: String) -> CoreFuture<()> {
        let request = self.fetch_presence(user_id);
        self.run(async move {
            ensure!(request.await?, "the server does not tell");
            Ok(())
        })
    }

    /// Whether the server told. An error says nothing about the person: the
    /// server was not reached, or could not answer now.
    fn fetch_presence(
        &self,
        user_id: String,
    ) -> impl Future<Output = Result<bool>> + crate::tasks::SendOutsideWasm + use<> {
        let core = self.clone();
        async move {
            let client = core.client().await?;
            let user = UserId::parse(&user_id).context("not a Matrix ID")?;
            let answer = client
                .send(get_presence::v3::Request::new(user))
                .with_request_config(RequestConfig::short_retry())
                .await;
            let response = match answer {
                Ok(response) => response,
                Err(err) if tells_no_presence(err.client_api_error_kind()) => return Ok(false),
                Err(err) => return Err(crate::tasks::error(err)),
            };
            core.emit(CoreEvent::Presence(UserPresence {
                user_id,
                state: Presence::from_matrix(response.presence, false),
                status_msg: crate::visible_text::clean_name(response.status_msg.as_deref()),
                last_active_ago: response.last_active_ago.map(|ago| ago.as_millis() as u64),
            }));
            Ok(true)
        }
    }

    /// The own profile for editing. Unlike [`Core::request_profile`] this
    /// fails when something cannot be read: saving an edit of a half-read
    /// profile would delete the missing parts. Badges are not included.
    pub fn load_own_profile(&self) -> CoreFuture<UserProfile> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client.user_id().context("not logged in")?.to_owned();
            let mut profile = UserProfile {
                user_id: own.to_string(),
                ..UserProfile::default()
            };
            let matrix = matrix_profile(&client, &own)
                .await
                .context(diddy_i18n::t!("Could not load your profile."))?;
            profile.display_name = crate::visible_text::clean_name(matrix.display_name.as_deref());
            profile.avatar_url = matrix.avatar_url;
            profile.matrix_loaded = true;
            profile.diddy = read_own_diddy(&client)
                .await
                .context(diddy_i18n::t!("Could not load your profile."))?;
            Ok(profile)
        })
    }

    /// The signed-in user's display name and profile picture.
    pub fn own_profile(&self) -> CoreFuture<OwnProfile> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client.user_id().context("not logged in")?.to_owned();
            matrix_profile(&client, &own)
                .await
                .context(diddy_i18n::t!("Could not load your profile."))
        })
    }

    /// An empty name removes the display name.
    pub fn set_display_name(&self, name: String) -> CoreFuture<()> {
        self.change_profile(ProfileUpdate {
            display_name: Some(name),
            ..ProfileUpdate::default()
        })
    }

    /// Uploads the picture at `path` as the profile picture.
    pub fn set_avatar(&self, path: PathBuf) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let image = crate::tasks::task::spawn_blocking(move || ImageUpload::read(&path))
                .await
                .map_err(crate::tasks::error)?
                .map_err(anyhow::Error::msg)?;
            core.change_profile(ProfileUpdate {
                avatar: Some(AvatarUpdate::Set(image)),
                ..ProfileUpdate::default()
            })
            .await
        })
    }

    pub fn remove_avatar(&self) -> CoreFuture<()> {
        self.change_profile(ProfileUpdate {
            avatar: Some(AvatarUpdate::Remove),
            ..ProfileUpdate::default()
        })
    }

    fn change_profile(&self, update: ProfileUpdate) -> CoreFuture<()> {
        let saved = self.update_own_profile(update);
        Box::pin(async move { saved.await.map(|_| ()) })
    }

    /// Saves the own profile: display name, avatar, banner and the Diddy
    /// extras. Returns who sees the Diddy extras now, `None` without any.
    pub fn update_own_profile(&self, update: ProfileUpdate) -> CoreFuture<Option<Shared>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client.user_id().context("not logged in")?.to_string();
            let outcome = {
                let _writing = core.inner.profiles.writing.lock().await;
                core.save_own_profile(&client, update).await
            };
            // Whatever happened, the next read must see the server's state.
            core.inner.profiles.invalidate(&own);
            let outcome = outcome?;
            // The change is saved; failing to read it back is not a failure.
            if let Err(err) = core.request_profile(own, true).await {
                warn!("reloading the own profile failed: {err:#}");
            }
            Ok(outcome)
        })
    }

    /// Mirrors a chosen presence into the profile's `status`, which is how
    /// other Diddy clients learn about Do Not Disturb. Best effort: Matrix
    /// presence and the local marker already work without it.
    pub(crate) fn mirror_status(&self, presence: Presence) {
        let core = self.clone();
        self.spawn(async move {
            if let Err(err) = core.write_status(presence).await {
                debug!("mirroring the status into the profile failed: {err:#}");
            }
        });
    }

    async fn write_status(&self, presence: Presence) -> Result<()> {
        let client = self.client().await?;
        let own = client.user_id().context("not logged in")?.to_string();
        let status = ProfileStatus::from_presence(presence);
        let _writing = self.inner.profiles.writing.lock().await;
        let now = now_ms();
        let changed = self.change_account_list(&client, OWN_PROFILE_EVENT, move |stored| {
            let mut diddy = profile::parse_my_profile(stored).unwrap_or_default();
            if diddy.status == Some(status) {
                return Ok(None);
            }
            diddy.status = Some(status);
            Ok(Some(profile::with_my_profile(stored, diddy.to_json(), now)))
        });
        if changed.await?.is_none() {
            return Ok(());
        }
        self.publish_own_profile(&client).await?;
        self.inner.profiles.invalidate(&own);
        Ok(())
    }

    async fn load_profile(
        &self,
        user_id: &str,
        ticket: u64,
        loads: &ProfileLoads,
    ) -> Result<UserProfile> {
        let profiles = &self.inner.profiles;
        let matrix_slot = loads.matrix.acquire().await?;
        let current = || {
            profiles
                .cache
                .lock()
                .is_ok_and(|cache| cache.is_current(user_id, ticket))
        };
        anyhow::ensure!(current(), "superseded profile request");
        let client = self.client().await?;
        let user = UserId::parse(user_id).context("not a Matrix ID")?;
        // Only the final result enters the TTL cache. The UI can show the name
        // and start the thumbnail while the badges are still loading.
        let preview = |profile: &UserProfile| {
            if (profile.display_name.is_some() || profile.avatar_url.is_some()) && current() {
                self.emit(CoreEvent::Profile {
                    preview: true,
                    user_id: user_id.to_owned(),
                    profile: Arc::new(profile.clone()),
                });
            }
        };
        let (mut profile, field, missing_key) = name_and_picture(&client, &user, preview).await;
        drop(matrix_slot);
        // A refresh may have replaced this row while the server answered.
        anyhow::ensure!(current(), "superseded profile request");
        let _slot = loads.extra.acquire().await?;
        anyhow::ensure!(current(), "superseded profile request");
        let field = if client.user_id() == Some(&*user) {
            // Everybody else sees the fields, if anything.
            match read_own_diddy(&client).await {
                Ok(diddy) => profile.diddy = diddy,
                Err(err) => warn!("reading the own profile failed: {err:#}"),
            }
            match crate::account_lists::fetch(&client, SHARING_EVENT).await {
                Ok(sharing) => Arc::new(own_badges(&sharing)),
                Err(err) => {
                    warn!("reading the own badges failed: {err:#}");
                    field
                }
            }
        } else {
            if let Some(id) = missing_key {
                self.ask_for_key(&client, &user, &id);
            }
            self.take_badges_from(&client, &user, field.clone());
            field
        };
        profile.badges = self.confirmed_badges(&client, &profile, &field).await;
        Ok(profile)
    }

    async fn save_own_profile(
        &self,
        client: &Client,
        update: ProfileUpdate,
    ) -> Result<Option<Shared>> {
        let account = client.account();
        if let Some(name) = update.display_name.as_deref() {
            let name = name.trim();
            account
                .set_display_name((!name.is_empty()).then_some(name))
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not change the display name."))?;
        }
        match update.avatar {
            Some(AvatarUpdate::Set(avatar)) => {
                let mime = parse_mime(&avatar.mime)?;
                account
                    .upload_avatar(&mime, avatar.data)
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!("Could not upload the profile picture."))?;
            }
            Some(AvatarUpdate::Remove) => account
                .set_avatar_url(None)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not remove the profile picture."))?,
            None => {}
        }
        let mut diddy = update.diddy;
        // A banner alone must not replace the rest of the stored profile.
        if update.banner.is_some() && diddy.is_none() {
            diddy = read_own_diddy(client).await?;
        }
        if let Some(banner) = update.banner {
            let mime = parse_mime(&banner.mime)?;
            let uploaded = client
                .media()
                .upload(&mime, banner.data, None)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not upload the banner."))?;
            let diddy = diddy.get_or_insert_with(DiddyProfile::default);
            diddy.set_banner(Some(uploaded.content_uri.as_str()));
            diddy.set_banner_pos(update.banner_pos);
        }
        let Some(mut diddy) = diddy else {
            return Ok(None);
        };
        // Not if the owner does not want to show it.
        if diddy.client_version.is_some() {
            diddy.stamp_version(env!("CARGO_PKG_VERSION"));
        }
        let content = diddy.to_json();
        let size = serde_json::to_string(&content)?.len();
        if size > MAX_CONTENT_CHARS {
            bail!(diddy_i18n::t!(
                "Too much data to save ({{size}} of {{max}} characters). Shorten the texts.",
                size = size,
                max = MAX_CONTENT_CHARS
            ));
        }

        let now = now_ms();
        self.change_account_list(client, OWN_PROFILE_EVENT, move |stored| {
            let there = stored.get("profile") == Some(&content);
            Ok((!there).then(|| profile::with_my_profile(stored, content.clone(), now)))
        })
        .await
        .context(t!("Could not save your profile."))?;
        let shared = self
            .publish_own_profile(client)
            .await
            .context(diddy_i18n::t!(
                "Saved to your account, but others do not see the change yet."
            ))?;
        Ok(Some(shared))
    }
}

/// What the server says about somebody.
#[derive(Default)]
struct Answer {
    matrix: OwnProfile,
    diddy: Option<DiddyProfile>,
    badges: Badges,
    /// The profile is for contacts, and we do not have the key of this ID.
    missing_key: Option<String>,
}

impl Answer {
    fn new(user: &UserId, response: &get_profile::v3::Response, keys: &KnownKeys) -> Self {
        let text = |field| response.data.get(field).and_then(Value::as_str);
        let public = Published::of(response).opened(user.as_str(), keys);
        let still_sealed = public.profile.as_ref().and_then(sealed_with);
        Self {
            missing_key: still_sealed.map(str::to_owned),
            matrix: OwnProfile {
                display_name: text("displayname").map(str::to_owned),
                avatar_url: text("avatar_url").map(str::to_owned),
            },
            diddy: (public.profile.as_ref()).and_then(profile::public_profile),
            badges: (public.badges.as_ref())
                .map(Badges::from_json)
                .unwrap_or_default(),
        }
    }
}

/// The profile of `user` as the server tells it; empty for somebody without
/// one. Fails when the server cannot or will not say.
async fn ask_for_profile(client: &Client, user: &UserId) -> Result<Answer> {
    match crate::other_servers::profile(client, user).await {
        Ok(response) => {
            let sealed = response.data.get(PROFILE_FIELD).and_then(sealed_with);
            let keys = match sealed {
                Some(_) => contacts::known_keys(client).await,
                None => KnownKeys::default(),
            };
            Ok(Answer::new(user, &response, &keys))
        }
        Err(err) if err.client_api_error_kind() == Some(&ErrorKind::NotFound) => {
            Ok(Answer::default())
        }
        Err(err) => Err(crate::tasks::error(err)),
    }
}

/// The own Diddy profile, from the account data.
async fn read_own_diddy(client: &Client) -> Result<Option<DiddyProfile>> {
    let content = crate::account_lists::fetch(client, OWN_PROFILE_EVENT).await?;
    Ok(profile::parse_my_profile(&content))
}

/// The plain Matrix profile of `user`; unset fields are `None`.
async fn matrix_profile(client: &Client, user: &UserId) -> Result<OwnProfile> {
    Ok(ask_for_profile(client, user).await?.matrix)
}

/// What the server says about `user`, their badge field, and the ID of the key
/// that is missing to read the rest. `preview` gets each
/// thing worth showing until all is there. The signed-in user keeps the name
/// and picture they had until the server answers, and when it does not.
async fn name_and_picture(
    client: &Client,
    user: &UserId,
    preview: impl Fn(&UserProfile),
) -> (UserProfile, Arc<Badges>, Option<String>) {
    let mut profile = UserProfile {
        user_id: user.to_string(),
        ..UserProfile::default()
    };
    let own = client.user_id() == Some(user);
    if own && let Some(last) = last_own_profile(client).await {
        set_matrix_profile(&mut profile, last);
        preview(&profile);
    }
    // Servers may hide it from strangers.
    let mut badges = Badges::default();
    let mut missing_key = None;
    match ask_for_profile(client, user).await {
        Ok(answer) => {
            if own {
                keep_own_profile(client, &answer.matrix).await;
            }
            set_matrix_profile(&mut profile, answer.matrix);
            profile.diddy = answer.diddy;
            badges = answer.badges;
            missing_key = answer.missing_key;
            preview(&profile);
        }
        Err(err) => debug!("no Matrix profile for {user}: {err:#}"),
    }
    (profile, Arc::new(badges), missing_key)
}

fn set_matrix_profile(profile: &mut UserProfile, matrix: OwnProfile) {
    profile.display_name = crate::visible_text::clean_name(matrix.display_name.as_deref());
    profile.avatar_url = matrix.avatar_url;
    profile.matrix_loaded = true;
}

/// Where the state store keeps the signed-in user's name and picture.
const OWN_PROFILE_KEY: &[u8] = b"app.diddy.own_profile";

/// The signed-in user's name and picture as the server said them last.
async fn last_own_profile(client: &Client) -> Option<OwnProfile> {
    let stored = client.state_store().get_custom_value(OWN_PROFILE_KEY).await;
    serde_json::from_slice(&stored.ok()??).ok()
}

async fn keep_own_profile(client: &Client, profile: &OwnProfile) {
    if last_own_profile(client).await.as_ref() == Some(profile) {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(profile) else {
        return;
    };
    if let Err(err) = client
        .state_store()
        .set_custom_value_no_read(OWN_PROFILE_KEY, bytes)
        .await
    {
        debug!("keeping the own profile failed: {err:#}");
    }
}

fn parse_mime(mime: &str) -> Result<mime::Mime> {
    // Validated by `ImageUpload::from_bytes`; this only converts.
    mime.parse().context("invalid image type")
}

/// Whether an error from the server means that it does not tell about this person: they share no
/// room with the user, or it knows no presence of them.
fn tells_no_presence(kind: Option<&ErrorKind>) -> bool {
    matches!(kind, Some(ErrorKind::Forbidden | ErrorKind::NotFound))
}

#[cfg(test)]
mod queue_tests {
    use std::pin::pin;

    use futures_util::FutureExt as _;

    use super::*;

    const ALICE: &str = "@alice:mock";
    const BOB: &str = "@bob:mock";

    /// The slot, if `waiter` has its turn. The first call puts it in the queue.
    fn turn<F>(waiter: &mut F) -> Option<Slot>
    where
        F: Future<Output = Result<Slot, oneshot::error::RecvError>> + Unpin,
    {
        waiter.now_or_never().map(Result::unwrap)
    }

    /// Every order of eight times asking, finishing and giving up.
    #[test]
    fn rows_are_served_newest_first_and_all_of_them() {
        const LIMIT: usize = 2;
        const STEPS: u32 = 8;
        for mut script in 0..4_u32.pow(STEPS) {
            let slots = Slots::new(LIMIT, Order::NewestFirst);
            let mut held = Vec::new();
            // Oldest first.
            let mut waiting = Vec::new();
            for _ in 0..STEPS {
                match script % 4 {
                    0 => {
                        let mut row = Box::pin(slots.acquire());
                        match turn(&mut row) {
                            Some(slot) => held.push(slot),
                            None => waiting.push(row),
                        }
                    }
                    1 => {
                        let finished = held.pop().map(drop).is_some();
                        if finished && let Some(mut newest) = waiting.pop() {
                            held.push(turn(&mut newest).expect("the newest is next"));
                        }
                    }
                    2 if !waiting.is_empty() => drop(waiting.remove(0)),
                    3 => drop(waiting.pop()),
                    _ => {}
                }
                script /= 4;
                assert!(waiting.iter_mut().all(|row| turn(row).is_none()));
                assert_eq!(held.len() + slots.available_permits(), LIMIT);
                assert!(waiting.is_empty() || held.len() == LIMIT);
            }
            while let Some(done) = held.pop() {
                drop(done);
                if let Some(mut newest) = waiting.pop() {
                    held.push(turn(&mut newest).expect("the newest is next"));
                }
            }
            assert!(waiting.is_empty());
            assert_eq!(slots.available_permits(), LIMIT);
        }
    }

    #[test]
    fn refreshes_are_served_in_arrival_order() {
        let slots = Slots::new(1, Order::Arrival);
        let held = slots.try_acquire_many(1).unwrap();
        let mut first = pin!(slots.acquire());
        let mut second = pin!(slots.acquire());
        assert!(turn(&mut first).is_none());
        assert!(turn(&mut second).is_none());
        drop(held);
        assert!(turn(&mut second).is_none());
        drop(turn(&mut first).expect("the first is next"));
        assert!(turn(&mut second).is_some());
    }

    #[test]
    fn a_slot_handed_to_a_request_that_is_gone_passes_on() {
        let slots = Slots::new(1, Order::NewestFirst);
        let held = slots.try_acquire_many(1).unwrap();
        let mut older = pin!(slots.acquire());
        let mut newer = Box::pin(slots.acquire());
        assert!(turn(&mut older).is_none());
        assert!(turn(&mut newer).is_none());
        drop(held);
        // It had its turn but never looked.
        drop(newer);
        drop(turn(&mut older).expect("the slot is not lost"));
        assert_eq!(slots.available_permits(), 1);
    }

    #[test]
    fn a_row_passed_by_newer_ones_still_counts() {
        let profiles = Profiles::default();
        let older = profiles.begin(ALICE, false).unwrap();
        let newer = profiles.begin(BOB, false).unwrap();
        // Drawn again while it waits: nothing more is queued.
        assert_eq!(profiles.begin(ALICE, false), None);
        assert!(profiles.end(BOB, newer));
        assert!(profiles.end(ALICE, older));

        // A card replaces the waiting row, whichever is served first.
        let row = profiles.begin(ALICE, false).unwrap();
        let card = profiles.begin(ALICE, true).unwrap();
        assert!(!profiles.end(ALICE, row));
        assert!(profiles.end(ALICE, card));
    }
}

#[cfg(test)]
mod tests;
