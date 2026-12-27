//! Reads and writes profiles over Matrix. The format, the trust rules and
//! where the data lives are in [`crate::profile`].
//!
//! Custom state events do not arrive through sliding sync, so nothing here
//! relies on the local store. A user's profile is found with one filtered
//! `/messages` request per options room (type + sender), which covers state
//! events, message mode and, through the SDK's decryption, encrypted rooms.

mod badges;

use diddy_i18n::t;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use web_time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt as _;
use matrix_sdk::config::RequestConfig;
use matrix_sdk::room::{Messages, MessagesOptions};
use matrix_sdk::ruma::{
    OwnedUserId, UInt, UserId,
    api::client::{
        filter::RoomEventFilter,
        presence::get_presence,
        profile::get_profile,
        room::{Visibility, create_room},
        state::get_state_event_for_key,
    },
    api::error::ErrorKind,
    events::{AnyGlobalAccountDataEventContent, AnyInitialStateEvent, StateEventType},
    serde::Raw,
};
use matrix_sdk::{Client, Room};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tracing::{debug, warn};

use super::{Core, CoreFuture};
use crate::events::{CoreEvent, UserPresence};
use crate::presence::Presence;
use crate::profile::{
    self, AvatarUpdate, BADGE_AWARD_EVENT, BADGE_DEF_EVENT, Candidate, DiddyProfile, ImageUpload,
    KEY_FIELD, MAX_CONTENT_CHARS, OPTIONS_MARKER_EVENT, OPTIONS_ROOM_NAME, OWN_PROFILE_EVENT,
    OwnProfile, PROFILE_EVENT, PROFILE_TTL, ProfileCache, ProfileStatus, ProfileUpdate, RoomBadges,
    SaveOutcome, UserProfile,
};

/// Badge data of an options room changes rarely and takes several requests.
const BADGE_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// A profile is usually the newest event of its sender; encrypted rooms hold
/// other (non-profile) messages of that sender, so look a little further.
const PROFILE_SCAN_PAGES: usize = 3;
const PROFILE_SCAN_LIMIT: u32 = 20;
const BADGE_SCAN_PAGES: usize = 5;
const BADGE_SCAN_LIMIT: u32 = 100;
const ENCRYPTED: &str = "m.room.encrypted";
/// A timeline asks for all its visible senders at once; each profile takes
/// several requests.
const PARALLEL_LOADS: usize = 4;

type BadgeCache = HashMap<String, (Instant, Arc<RoomBadges>)>;

/// Per-session profile state, owned by the core. Cleared on logout.
pub(crate) struct Profiles {
    cache: std::sync::Mutex<ProfileCache>,
    badges: std::sync::Mutex<BadgeCache>,
    /// Per-room locks held while scanning badges, so parallel loads for the
    /// same options room coalesce without blocking scans of other rooms.
    badge_scans: std::sync::Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    // Slow options-room scans must not block other users' Matrix pictures.
    matrix_loads: Semaphore,
    extra_loads: Semaphore,
    /// Held while the own profile is read, changed and written back.
    writing: AsyncMutex<()>,
    /// Rooms used as options rooms without the marker ("message mode"),
    /// from the account data (`app.diddy.options_rooms`).
    light_rooms: std::sync::Mutex<Vec<String>>,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            cache: Default::default(),
            badges: Default::default(),
            badge_scans: Default::default(),
            matrix_loads: Semaphore::new(PARALLEL_LOADS),
            extra_loads: Semaphore::new(PARALLEL_LOADS),
            writing: Default::default(),
            light_rooms: Default::default(),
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
        if let Ok(mut badges) = self.badges.lock() {
            badges.clear();
        }
        if let Ok(mut scans) = self.badge_scans.lock() {
            scans.retain(|_, scan| Arc::strong_count(scan) > 1);
        }
    }

    /// Drops cached profiles and badge snapshots, also those on their way,
    /// while keeping session metadata (`light_rooms`) intact when moving an
    /// account to the background.
    pub(crate) fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
        if let Ok(mut badges) = self.badges.lock() {
            badges.clear();
        }
        if let Ok(mut scans) = self.badge_scans.lock() {
            scans.clear();
        }
    }

    fn badge_scan_lock(&self, room_id: &str) -> Arc<AsyncMutex<()>> {
        let mut scans = self
            .badge_scans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scans
            .entry(room_id.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    pub(crate) fn clear(&self) {
        self.clear_cache();
        self.set_light_rooms(Vec::new());
    }

    pub(super) fn set_light_rooms(&self, rooms: Vec<String>) {
        if let Ok(mut light) = self.light_rooms.lock() {
            *light = rooms;
        }
    }

    pub(super) fn light_rooms(&self) -> Vec<String> {
        self.light_rooms
            .lock()
            .map(|light| light.clone())
            .unwrap_or_default()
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

    fn cached_badges(&self, room_id: &str) -> Option<Arc<RoomBadges>> {
        let badges = self.badges.lock().ok()?;
        let (at, data) = badges.get(room_id)?;
        (at.elapsed() < BADGE_TTL).then(|| data.clone())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Core {
    /// Loads a user's profile and sends it as [`CoreEvent::Profile`]. A fresh
    /// cached copy is re-sent without asking the server; `force` skips it.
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
            let result = core.load_profile(&user_id, ticket).await;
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

    /// Forgets a cached profile, e.g. when something shows it changed.
    pub fn invalidate_profile(&self, user_id: &str) {
        self.inner.profiles.invalidate(user_id);
    }

    /// The own profile for editing. Unlike [`Core::request_profile`] this
    /// fails when something cannot be read: saving an edit of a half-read
    /// profile would delete the missing parts. Badges are not included.
    pub fn load_own_profile(&self) -> CoreFuture<UserProfile> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client.user_id().context("not logged in")?.to_owned();
            core.read_own_profile(&client, &own)
                .await
                .context(diddy_i18n::t!("Could not load your profile."))
        })
    }

    async fn read_own_profile(&self, client: &Client, own: &UserId) -> Result<UserProfile> {
        let (matrix, diddy) = at_once(
            matrix_profile(client, own),
            self.read_own_diddy(client, own.as_str()),
        )
        .await?;
        let mut profile = UserProfile {
            user_id: own.to_string(),
            diddy,
            ..UserProfile::default()
        };
        set_matrix_profile(&mut profile, matrix);
        Ok(profile)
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

    /// The same rooms used for writes, including message-mode rooms.
    pub fn profile_data_rooms(&self) -> CoreFuture<Vec<profile::ProfileDataRoom>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(options_rooms(&client, &core.inner.profiles.light_rooms())
                .into_iter()
                .map(|room| {
                    let encryption = room.encryption_state();
                    profile::ProfileDataRoom {
                        id: room.room_id().to_string(),
                        name: room.name().unwrap_or_else(|| room.room_id().to_string()),
                        encrypted: (!encryption.is_unknown()).then(|| encryption.is_encrypted()),
                        members: room.joined_members_count(),
                    }
                })
                .collect())
        })
    }

    /// The name of the room that carries profile cards, badges and name
    /// styles to other people; `None` while the user is in none.
    pub fn profile_data_room(&self) -> CoreFuture<Option<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(options_rooms(&client, &core.inner.profiles.light_rooms())
                .first()
                .map(|room| room.name().unwrap_or_else(|| room.room_id().to_string())))
        })
    }

    /// Creates the hidden room that carries profile cards and writes the
    /// saved profile into it. Does nothing if there is such a room already.
    /// Returns the room's id.
    pub fn create_profile_data_room(&self, name: String) -> CoreFuture<String> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client.user_id().context("not logged in")?.to_string();
            let _writing = core.inner.profiles.writing.lock().await;
            if let Some(room) = options_rooms(&client, &core.inner.profiles.light_rooms()).first() {
                return Ok(room.room_id().to_string());
            }
            // Read before the room exists: it holds nothing to read yet.
            let stored = core.read_own_diddy(&client, &own).await;
            let room = client
                .create_room(options_room_request(&name)?)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not create the room."))?;
            match stored {
                Ok(Some(profile)) => {
                    if let Err(err) = write_to_room(&client, &room, &own, &profile.to_json()).await
                    {
                        warn!("writing the profile into the new room failed: {err:#}");
                    }
                }
                Ok(None) => {}
                Err(err) => warn!("reading the saved profile failed: {err:#}"),
            }
            core.inner.profiles.invalidate(&own);
            Ok(room.room_id().to_string())
        })
    }

    /// Saves the own profile: display name, avatar, banner and the Diddy
    /// extras. See [`crate::profile`] for where each part goes.
    pub fn update_own_profile(&self, update: ProfileUpdate) -> CoreFuture<SaveOutcome> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let own = client.user_id().context("not logged in")?.to_string();
            let outcome = {
                let _writing = core.inner.profiles.writing.lock().await;
                core.save_own_profile(&client, &own, update).await
            };
            // Whatever happened, the next read must see the server's state.
            core.inner.profiles.invalidate(&own);
            let outcome = outcome?;
            // The change is saved: nobody has to wait until it is read back,
            // and failing to do so is not a failure.
            let read_back = core.request_profile(own, true);
            core.spawn(async move {
                if let Err(err) = read_back.await {
                    warn!("reloading the own profile failed: {err:#}");
                }
            });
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
        // Never write on top of a profile that could not be read.
        let current = self.read_own_diddy(&client, &own).await?;
        if current.as_ref().and_then(|p| p.status) == Some(status) {
            return Ok(());
        }
        let mut diddy = current.unwrap_or_default();
        diddy.status = Some(status);
        self.save_own_profile(
            &client,
            &own,
            ProfileUpdate {
                diddy: Some(diddy),
                ..ProfileUpdate::default()
            },
        )
        .await?;
        self.inner.profiles.invalidate(&own);
        Ok(())
    }

    async fn load_profile(&self, user_id: &str, ticket: u64) -> Result<UserProfile> {
        let profiles = &self.inner.profiles;
        let matrix_slot = profiles.matrix_loads.acquire().await?;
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
        // and start the thumbnail while the options rooms and badges are still
        // loading.
        let preview = |profile: &UserProfile| {
            if (profile.display_name.is_some() || profile.avatar_url.is_some()) && current() {
                self.emit(CoreEvent::Profile {
                    preview: true,
                    user_id: user_id.to_owned(),
                    profile: Arc::new(profile.clone()),
                });
            }
        };
        let mut profile = name_and_picture(&client, &user, preview).await;
        drop(matrix_slot);
        let _slot = profiles.extra_loads.acquire().await?;
        anyhow::ensure!(current(), "superseded profile request");
        let rooms = options_rooms(&client, &self.inner.profiles.light_rooms());
        let scan_rooms = futures_util::stream::iter(rooms.iter().cloned())
            .map(|room| {
                let user = user.clone();
                async move {
                    match scan_profile(&room, &user).await {
                        Ok(found) => found,
                        Err(err) => {
                            warn!(
                                room_id = %room.room_id(),
                                "reading the profile failed: {err:#}"
                            );
                            None
                        }
                    }
                }
            })
            .buffer_unordered(4)
            .collect::<Vec<_>>();
        let backup_fut = async {
            if client.user_id() == Some(&*user) {
                match read_backup(&client).await {
                    Ok(backup) => Some(backup),
                    Err(err) => {
                        warn!("reading the profile from the account data failed: {err:#}");
                        None
                    }
                }
            } else {
                None
            }
        };
        let (mut stored, backup) = tokio::join!(scan_rooms, backup_fut);
        if let Some(backup) = backup {
            stored.push(backup);
        }
        profile.diddy = profile::pick_newest_profile(&stored);

        let shown = profile
            .diddy
            .as_ref()
            .map(|d| d.shown_badges.clone())
            .unwrap_or_default();
        let badge_rooms: Vec<Arc<RoomBadges>> = futures_util::stream::iter(rooms.iter().cloned())
            .map(|room| async move { self.room_badges(&room).await })
            .buffer_unordered(4)
            .collect()
            .await;
        let badge_refs: Vec<RoomBadges> = badge_rooms.iter().map(|b| (**b).clone()).collect();
        profile.badges = profile::badges_for_user(user_id, &shown, &badge_refs);
        Ok(profile)
    }

    /// The own profile as stored right now: rooms and account data.
    async fn read_own_diddy(&self, client: &Client, own: &str) -> Result<Option<DiddyProfile>> {
        let user = UserId::parse(own)?;
        let rooms = options_rooms(client, &self.inner.profiles.light_rooms());
        let scan_rooms = futures_util::stream::iter(rooms)
            .map(|room| {
                let user = user.clone();
                async move { scan_profile(&room, &user).await }
            })
            .buffer_unordered(4)
            .collect::<Vec<_>>();
        let (room_results, backup) = tokio::join!(scan_rooms, read_backup(client));
        let mut stored = Vec::with_capacity(room_results.len() + 1);
        for result in room_results {
            stored.push(result?);
        }
        stored.push(backup?);
        Ok(profile::pick_newest_profile(&stored))
    }

    /// Badge definitions and awards of one options room, cached for a while.
    async fn room_badges(&self, room: &Room) -> Arc<RoomBadges> {
        let key = room.room_id().to_string();
        if let Some(data) = self.inner.profiles.cached_badges(&key) {
            return data;
        }
        let scan_lock = self.inner.profiles.badge_scan_lock(&key);
        let _scanning = scan_lock.lock().await;
        if let Some(data) = self.inner.profiles.cached_badges(&key) {
            return data;
        }
        let mut data = RoomBadges::default();
        match scan_events(
            room,
            &[BADGE_DEF_EVENT, BADGE_AWARD_EVENT, ENCRYPTED],
            None,
            BADGE_SCAN_PAGES,
            BADGE_SCAN_LIMIT,
            |_| false,
        )
        .await
        {
            Ok(events) => {
                let mut joined = HashMap::new();
                for (kind, key, candidate) in events {
                    if sender_is_joined(room, &candidate.sender, &mut joined).await {
                        data.ingest((kind, key, candidate));
                    }
                }
            }
            Err(err) => warn!(room_id = %key, "reading badges failed: {err:#}"),
        }
        let data = Arc::new(data);
        if let Ok(mut badges) = self.inner.profiles.badges.lock() {
            badges.insert(key, (Instant::now(), data.clone()));
        }
        data
    }

    async fn save_own_profile(
        &self,
        client: &Client,
        own: &str,
        update: ProfileUpdate,
    ) -> Result<SaveOutcome> {
        let ProfileUpdate {
            display_name,
            avatar,
            banner,
            banner_pos,
            diddy,
        } = update;
        let account = client.account();
        // Before the picture: the server writes both into the same events.
        if let Some(name) = display_name.as_deref() {
            let name = name.trim();
            account
                .set_display_name((!name.is_empty()).then_some(name))
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not change the display name."))?;
        }
        let save_avatar = async {
            match avatar {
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
            anyhow::Ok(())
        };
        let with_banner = async {
            let Some(banner) = banner else {
                return anyhow::Ok(diddy);
            };
            // A banner alone must not replace the rest of the stored profile.
            let stored = match diddy {
                Some(diddy) => Some(diddy),
                None => self.read_own_diddy(client, own).await?,
            };
            let mime = parse_mime(&banner.mime)?;
            let uploaded = client
                .media()
                .upload(&mime, banner.data, None)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not upload the banner."))?;
            let mut diddy = stored.unwrap_or_default();
            diddy.set_banner(Some(uploaded.content_uri.as_str()));
            diddy.set_banner_pos(banner_pos);
            Ok(Some(diddy))
        };
        let ((), diddy) = at_once(save_avatar, with_banner).await?;
        let Some(mut diddy) = diddy else {
            return Ok(SaveOutcome { shared_rooms: 0 });
        };
        // Preserve the owner's opt-out even when mirroring a status change.
        if diddy.client_version.is_some() {
            diddy.stamp_version(env!("CARGO_PKG_VERSION"));
        }
        let content = diddy.to_json();
        let size = serde_json::to_string(&content)?.len() + KEY_FIELD.len() + own.len() + 8;
        if size > MAX_CONTENT_CHARS {
            bail!(diddy_i18n::t!(
                "Too much data to save ({{size}} of {{max}} characters). Shorten the texts.",
                size = size,
                max = MAX_CONTENT_CHARS
            ));
        }

        // Every device of the account reads the account data, also without an
        // options room.
        let backup = Raw::<AnyGlobalAccountDataEventContent>::from_json_string(
            profile::backup_content(&content, now_ms()).to_string(),
        )?;
        let save_backup = async {
            account
                .set_account_data_raw(OWN_PROFILE_EVENT.into(), backup)
                .await
                .map_err(|err| warn!("saving the profile to the account data failed: {err}"))
                .is_ok()
        };
        let rooms = options_rooms(client, &self.inner.profiles.light_rooms());
        let content = &content;
        let write_rooms = futures_util::stream::iter(rooms.iter().cloned())
            .map(|room| async move {
                let written = write_to_room(client, &room, own, content).await;
                if let Err(err) = &written {
                    warn!(room_id = %room.room_id(), "writing the profile failed: {err:#}");
                }
                written
            })
            // In the order of the rooms, so that the same error is told.
            .buffered(PARALLEL_WRITES - 1)
            .collect::<Vec<_>>();
        let (backup_saved, written) = tokio::join!(save_backup, write_rooms);

        let mut shared_rooms = 0;
        let mut last_error = None;
        for room in written {
            match room {
                Ok(()) => shared_rooms += 1,
                Err(err) => last_error = Some(err),
            }
        }
        if !backup_saved && shared_rooms == 0 {
            bail!(last_error.map_or_else(
                || t!("Could not save your profile.").to_owned(),
                |err| diddy_i18n::t!(
                    "Could not save your profile: {{error}}",
                    error = format!("{err:#}")
                )
            ));
        }
        if !rooms.is_empty() && shared_rooms == 0 {
            bail!(diddy_i18n::t!(
                "Saved to your account, but no Diddy Options room accepted it."
            ));
        }
        Ok(SaveOutcome { shared_rooms })
    }
}

/// Runs both at the same time and fails as if `second` came after `first`: an
/// error of `first` ends both, one of `second` waits for `first` to be done.
async fn at_once<A, B>(
    first: impl Future<Output = Result<A>>,
    second: impl Future<Output = Result<B>>,
) -> Result<(A, B)> {
    let second = async { anyhow::Ok(second.await) };
    let (first, second) = futures_util::future::try_join(first, second).await?;
    Ok((first, second?))
}

/// The plain Matrix profile of `user`; unset fields are `None`. Fails when the
/// server cannot or will not say.
async fn matrix_profile(client: &Client, user: &UserId) -> Result<OwnProfile> {
    match crate::other_servers::profile(client, user).await {
        Ok(response) => Ok(OwnProfile {
            display_name: profile_field(&response, "displayname"),
            avatar_url: profile_field(&response, "avatar_url"),
        }),
        Err(err) if err.client_api_error_kind() == Some(&ErrorKind::NotFound) => {
            Ok(OwnProfile::default())
        }
        Err(err) => Err(crate::tasks::error(err)),
    }
}

/// What the server says about `user`, without the Diddy extras. `preview` gets
/// each thing worth showing until these are there. The signed-in user keeps the
/// name and picture they had until the server answers, and when it does not.
async fn name_and_picture(
    client: &Client,
    user: &UserId,
    preview: impl Fn(&UserProfile),
) -> UserProfile {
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
    match matrix_profile(client, user).await {
        Ok(matrix) => {
            if own {
                keep_own_profile(client, &matrix).await;
            }
            set_matrix_profile(&mut profile, matrix);
            preview(&profile);
        }
        Err(err) => debug!("no Matrix profile for {user}: {err:#}"),
    }
    profile
}

fn set_matrix_profile(profile: &mut UserProfile, matrix: OwnProfile) {
    profile.display_name = crate::visible_text::clean_name(matrix.display_name.as_deref());
    profile.avatar_url = matrix.avatar_url;
    profile.matrix_loaded = true;
}

/// How much of the own profile is written at once: the account data and the
/// options rooms.
const PARALLEL_WRITES: usize = 4;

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

/// The request for a new options room (`optionsRoom.ts:createOptionsRoom`).
pub(super) fn options_room_request(name: &str) -> Result<create_room::v3::Request> {
    let name = name.trim();
    let marker = Raw::<AnyInitialStateEvent>::from_json_string(
        json!({ "type": OPTIONS_MARKER_EVENT, "state_key": "", "content": { "v": 1 } }).to_string(),
    )?;
    let power_levels = Raw::from_json_string(profile::options_room_power_levels().to_string())?;
    let mut request = create_room::v3::Request::new();
    request.name = Some(if name.is_empty() {
        OPTIONS_ROOM_NAME.to_owned()
    } else {
        name.to_owned()
    });
    request.topic = Some(profile::options_room_topic());
    request.visibility = Visibility::Private;
    request.preset = Some(create_room::v3::RoomPreset::PrivateChat);
    request.initial_state = vec![marker];
    request.power_level_content_override = Some(power_levels);
    Ok(request)
}

fn profile_field(response: &get_profile::v3::Response, key: &str) -> Option<String> {
    response
        .data
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The copy of the own profile in the account data. `Ok(None)` if there is
/// none (or it is unusable), `Err` if it could not be asked for.
async fn read_backup(client: &Client) -> Result<Option<profile::StoredProfile>> {
    let Some(raw) = client
        .account()
        .fetch_account_data(OWN_PROFILE_EVENT.into())
        .await
        .map_err(crate::tasks::error)?
    else {
        return Ok(None);
    };
    Ok(serde_json::from_str::<Value>(raw.json().get())
        .ok()
        .and_then(|content| profile::parse_backup(&content, now_ms())))
}

fn parse_mime(mime: &str) -> Result<mime::Mime> {
    // Validated by `ImageUpload::from_bytes`; this only converts.
    mime.parse().context("invalid image type")
}

/// Joined rooms that are Diddy options rooms, in a stable order: named or
/// tagged like one, or used as one in message mode (`light`).
fn options_rooms(client: &Client, light: &[String]) -> Vec<Room> {
    let mut rooms: Vec<Room> = client
        .joined_rooms()
        .into_iter()
        .filter(|room| {
            profile::is_options_room(room.name().as_deref(), room.topic().as_deref())
                || light.iter().any(|id| id == room.room_id().as_str())
        })
        .collect();
    rooms.sort_by(|a, b| a.room_id().cmp(b.room_id()));
    rooms
}

/// Newest profile `user` wrote into `room`, whatever way it was transported.
async fn scan_profile(room: &Room, user: &UserId) -> Result<Option<profile::StoredProfile>> {
    let target = user.to_string();
    let events = scan_events(
        room,
        &[PROFILE_EVENT, ENCRYPTED],
        Some(vec![user.to_owned()]),
        PROFILE_SCAN_PAGES,
        PROFILE_SCAN_LIMIT,
        // Newest first: the first valid profile is the answer.
        |found| {
            found
                .iter()
                .any(|(kind, key, _)| kind == PROFILE_EVENT && *key == target)
        },
    )
    .await?;
    let candidates: Vec<Candidate> = events
        .into_iter()
        .filter(|(kind, key, _)| kind == PROFILE_EVENT && *key == target)
        .map(|(_, _, candidate)| candidate)
        .collect();
    let Some(stored) = profile::newest_profile_of(&target, &candidates) else {
        return Ok(None);
    };
    // Data of somebody who left the options room no longer counts.
    let mut joined = HashMap::new();
    Ok(sender_is_joined(room, &target, &mut joined)
        .await
        .then_some(stored))
}

/// Pages backwards through the room's history for events of `types`, keeps
/// the valid Diddy ones. `done` is checked after each page.
async fn scan_events(
    room: &Room,
    types: &[&str],
    senders: Option<Vec<OwnedUserId>>,
    max_pages: usize,
    limit: u32,
    done: impl Fn(&[profile::Ingested]) -> bool,
) -> Result<Vec<profile::Ingested>> {
    let mut found = Vec::new();
    let mut from: Option<String> = None;
    for _ in 0..max_pages {
        let mut options = MessagesOptions::backward();
        options.limit = UInt::from(limit);
        options.from = from.clone();
        let mut filter = RoomEventFilter::default();
        filter.types = Some(types.iter().map(|t| (*t).to_owned()).collect());
        filter.senders = senders.clone();
        options.filter = filter;
        let Messages { end, chunk, .. } =
            room.messages(options).await.map_err(crate::tasks::error)?;
        let now = now_ms();
        for event in &chunk {
            let Ok(value) = serde_json::from_str::<Value>(event.raw().json().get()) else {
                continue;
            };
            if let Some(ingested) = profile::ingest_event(&value, now) {
                found.push(ingested);
            }
        }
        if done(&found) || chunk.is_empty() {
            break;
        }
        match end {
            Some(token) => from = Some(token),
            None => break,
        }
    }
    Ok(found)
}

/// Whether `sender` is currently a member of `room`. Unknown (the request
/// failed) counts as joined: refusing would hide data on a flaky connection.
async fn sender_is_joined(room: &Room, sender: &str, seen: &mut HashMap<String, bool>) -> bool {
    if let Some(known) = seen.get(sender) {
        return *known;
    }
    let joined = match UserId::parse(sender) {
        Ok(user) => match room.get_member(&user).await {
            Ok(Some(member)) => {
                *member.membership()
                    == matrix_sdk::ruma::events::room::member::MembershipState::Join
            }
            Ok(None) => false,
            Err(_) => true,
        },
        Err(_) => false,
    };
    seen.insert(sender.to_owned(), joined);
    joined
}

async fn write_to_room(client: &Client, room: &Room, own: &str, content: &Value) -> Result<()> {
    write_options_event(client, room, PROFILE_EVENT, own, content).await
}

async fn write_options_event(
    client: &Client,
    room: &Room,
    event_type: &str,
    key: &str,
    content: &Value,
) -> Result<()> {
    let encrypted = room
        .latest_encryption_state()
        .await
        .map(|state| state.is_encrypted())
        .unwrap_or(true);
    if !encrypted && has_marker(client, room).await {
        match room
            .send_state_event_raw(event_type, key, content.clone())
            .await
        {
            Ok(_) => return Ok(()),
            // Only "not allowed to write state here" falls back to a message.
            Err(err) if err.client_api_error_kind() == Some(&ErrorKind::Forbidden) => {
                debug!(room_id = %room.room_id(), "state writes refused, using message mode");
            }
            Err(err) => return Err(crate::tasks::error(err)),
        }
    }
    let mut message = content.clone();
    if let Some(map) = message.as_object_mut() {
        map.insert(KEY_FIELD.into(), json!(key));
    }
    room.send_raw(event_type, message)
        .await
        .map_err(crate::tasks::error)?;
    Ok(())
}

/// Whether an error from the server means that it does not tell about this person: they share no
/// room with the user, or it knows no presence of them.
fn tells_no_presence(kind: Option<&ErrorKind>) -> bool {
    matches!(kind, Some(ErrorKind::Forbidden | ErrorKind::NotFound))
}

/// Whether the room carries the `app.diddy.options` marker state event.
async fn has_marker(client: &Client, room: &Room) -> bool {
    let request = get_state_event_for_key::v3::Request::new(
        room.room_id().to_owned(),
        StateEventType::from(OPTIONS_MARKER_EVENT),
        String::new(),
    );
    client.send(request).await.is_ok()
}

#[cfg(test)]
mod tests;
