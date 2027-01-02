//! Several accounts in one process (#58): the `Core` commands over the
//! account registry in [`crate::accounts`].
//!
//! Every account has its own `Core` over its own data directory. The one on
//! screen is in the foreground; the other signed-in accounts keep syncing in
//! the background (#67), so their unread counts, notifications and calls
//! still reach the UI. Switching leaves this core running in the background
//! (or stops its session without signing out) and hands the UI the other
//! account's core: the one already running in the background, or a fresh one
//! that then restores that account's session as on start-up.

#[cfg(target_family = "wasm")]
use crate::browser_storage as fs;
#[cfg(not(target_family = "wasm"))]
use std::fs;
use std::sync::atomic::Ordering;

use anyhow::{Context, bail};
use tokio::sync::OwnedMutexGuard;
use tracing::{info, warn};

use super::{Core, CoreFuture};
use crate::accounts::{self, ConnectionProfile};
use crate::events::CoreEvent;
use crate::session;

/// What [`Core::switch_account`] hands over: the other account's core and
/// its list entry.
pub struct SwitchedAccount {
    pub core: Core,
    /// The events of a fresh core, which the UI must drain from now on;
    /// `None` when the account's core was already running in the background,
    /// whose events the UI drains already.
    pub events: Option<async_channel::Receiver<CoreEvent>>,
    pub profile: ConnectionProfile,
    /// Whether the account left behind goes on syncing in the background.
    pub left_running: bool,
}

/// A core started for a signed-in account that is not on screen, see
/// [`Core::open_in_background`].
pub struct BackgroundAccount {
    pub core: Core,
    pub events: async_channel::Receiver<CoreEvent>,
}

impl Core {
    /// The id of this core's account in the registry.
    pub fn account_id(&self) -> String {
        self.inner.paths.account_id().to_owned()
    }

    /// Lists the saved accounts, the original one first (#58).
    pub fn connection_profiles(&self) -> CoreFuture<Vec<ConnectionProfile>> {
        let paths = self.inner.paths.clone();
        self.run(async move {
            crate::tasks::task::spawn_blocking(move || {
                let registry = accounts::load(&paths.accounts_file());
                registry.profiles(paths.account_id(), |id| paths.for_account(id).has_session())
            })
            .await
            .map_err(crate::tasks::error)
            .context(diddy_i18n::t!("The connection list could not be loaded."))
        })
    }

    /// Saves a new account for `server` ("Open a separate login"). Pass its
    /// id to [`Core::switch_account`] to show its sign-in.
    pub fn add_account(&self, server: String) -> CoreFuture<ConnectionProfile> {
        let paths = self.inner.paths.clone();
        self.run(async move {
            let server = accounts::normalize_server(&server)?;
            crate::tasks::task::spawn_blocking(move || {
                let id = accounts::new_id();
                // The directory marks the account as present for the next start.
                fs::create_dir_all(paths.for_account(&id).data_dir())
                    .context(diddy_i18n::t!("The connection could not be saved."))?;
                accounts::update(&paths.accounts_file(), |registry| {
                    let entry = registry.add(id, server)?;
                    Ok(entry.profile(paths.account_id(), false))
                })
            })
            .await
            .map_err(crate::tasks::error)?
        })
    }

    /// Prepare a notification switch between running cores. Waiting for session
    /// work must have no side effects: the UI may discard this handoff if the
    /// user navigated in the meantime. Only the returned closure commits it.
    pub async fn prepare_promotion(
        &self,
        target: Core,
    ) -> impl FnOnce() -> anyhow::Result<SwitchedAccount> + use<> {
        let current = self.clone();
        let session = current.inner.session_change.clone().lock_owned().await;
        let incoming = if !current.is_on_screen() || current.account_id() == target.account_id() {
            None
        } else {
            Some(target.inner.session_change.clone().lock_owned().await)
        };
        move || {
            let incoming_guard = incoming;
            if incoming_guard.is_none() || !current.is_on_screen() || target.is_on_screen() {
                bail!(diddy_i18n::t!("The account could not be opened."));
            }
            let id = target.account_id();
            // Commit the active profile and the on-screen flags in the same
            // UI turn. A failed registry write leaves both cores untouched.
            let profile = accounts::update(&current.inner.paths.accounts_file(), |registry| {
                registry.set_active(&id)?;
                Ok(registry
                    .get(&id)
                    .context("account vanished")?
                    .profile(&id, true))
            })?;
            current.show_on_screen(false);
            target.show_on_screen(true);
            current.spawn_enter_background(session);
            Ok(SwitchedAccount {
                core: target,
                events: None,
                profile,
                left_running: true,
            })
        }
    }

    /// Switches to the account `id` and returns its core. The caller
    /// replaces this core with it and calls [`Core::restore`] on it unless
    /// it was already running.
    ///
    /// `running` is that account's core when it syncs in the background
    /// already; it is then taken over as it is. With `keep_running`, this
    /// account goes on syncing in the background if it is signed in (its call
    /// is left, it no longer checks for updates); otherwise its session stops
    /// (it stays signed in).
    ///
    /// An account that stops is closed before this resolves. One that goes
    /// on running is not waited for: it leaves its call and tidies up
    /// afterwards, and holds its session lock until then, so that switching
    /// back to it waits. If the switch fails, it has not been touched.
    ///
    /// An added account that was never signed in to is dropped when it is
    /// left, so abandoned "separate logins" do not pile up.
    pub fn switch_account(
        &self,
        id: String,
        running: Option<Core>,
        keep_running: bool,
    ) -> CoreFuture<SwitchedAccount> {
        let core = self.clone();
        self.run(async move {
            // Waits for a restore under way: an account left before it is
            // signed in would go on syncing with nobody to stop it.
            let session = core.inner.session_change.clone().lock_owned().await;
            // A second switch, asked of the account the first one has left.
            if !core.is_on_screen() {
                bail!(diddy_i18n::t!("The account could not be opened."));
            }
            let current = core.account_id();
            if id == current {
                bail!(diddy_i18n::t!("This account is already open."));
            }
            if running
                .as_ref()
                .is_some_and(|running| running.account_id() != id)
            {
                bail!(diddy_i18n::t!("This connection does not exist (any more)."));
            }
            let _incoming = match &running {
                Some(other) => Some(other.inner.session_change.clone().lock_owned().await),
                None => None,
            };
            let file = core.inner.paths.accounts_file();
            let check_file = file.clone();
            let check_id = id.clone();
            let exists = crate::tasks::task::spawn_blocking(move || {
                accounts::load(&check_file).get(&check_id).is_some()
            })
            .await
            .map_err(crate::tasks::error)
            .context("reading the connection list was interrupted")?;
            if !exists {
                bail!(diddy_i18n::t!("This connection does not exist (any more)."));
            }
            info!(from = current, to = id, keep_running, "switching account");
            // Sign-ins in progress belong to this account.
            core.inner.registration.lock().await.take();
            if let Err(err) = core.oauth_cancel().await {
                warn!("cancelling the browser login failed: {err:#}");
            }
            let signed_in = core.inner.active.lock().await.is_some();
            let left_running = keep_running && signed_in;
            // An account that stops is closed now, before its stores change
            // owner, and shows as offline so that it does not stay online until
            // the server times it out. One that goes on running is left alone
            // until the registry has the switch.
            let was_active = if left_running {
                false
            } else {
                // While there is still a session to tell it with.
                if let Err(err) = core.apply_on_screen(false).await {
                    warn!("setting the presence of the account left failed: {err:#}");
                }
                core.close_session().await
            };

            let paths = core.inner.paths.clone();
            let update_id = id.clone();
            let update_current = current.clone();
            let updated = crate::tasks::task::spawn_blocking(move || {
                let has_session = paths.has_session();
                let (profile, abandoned) = accounts::update(&file, |registry| {
                    registry.set_active(&update_id)?;
                    let abandoned = registry
                        .get(&update_current)
                        .is_some_and(|entry| accounts::is_abandoned(entry, has_session));
                    if abandoned {
                        registry.remove(&update_current)?;
                    }
                    let profile = registry
                        .get(&update_id)
                        .context("account vanished")?
                        .profile(&update_id, false);
                    Ok((profile, abandoned))
                })?;
                let next_paths = paths.for_account(&update_id);
                let signed_in = next_paths.has_session();
                anyhow::Ok((profile, abandoned, next_paths, signed_in))
            })
            .await
            .map_err(crate::tasks::error)
            .context("updating the account registry was interrupted")?;
            let switched = updated.map(|(profile, abandoned, next_paths, signed_in)| {
                let (new_core, events) = match running {
                    Some(running) => (running, None),
                    None => {
                        let (new_core, events) =
                            Core::with_shared_runtime(next_paths, core.inner.runtime.clone(), true);
                        (new_core, Some(events))
                    }
                };
                (
                    SwitchedAccount {
                        core: new_core,
                        events,
                        profile: ConnectionProfile {
                            signed_in,
                            ..profile
                        },
                        left_running,
                    },
                    abandoned,
                )
            });

            match switched {
                Ok((switched, abandoned)) => {
                    if abandoned {
                        info!(account = current, "dropping an account never signed in to");
                        let dir = core.inner.paths.data_dir().to_path_buf();
                        if let Err(err) = crate::tasks::fs::remove_dir_all(&dir).await
                            && err.kind() != std::io::ErrorKind::NotFound
                        {
                            warn!("failed to delete {}: {err}", dir.display());
                        }
                    }
                    // The account now on screen shows its status again; a core
                    // that ran in the background used its idle state meanwhile.
                    switched.core.show_on_screen(true);
                    // The account left shows as offline from now on.
                    if switched.left_running {
                        core.show_on_screen(false);
                        core.spawn_enter_background(session);
                    }
                    Ok(switched)
                }
                Err(err) => {
                    // Stay on this account, which shows its status again.
                    if was_active {
                        core.inner.on_screen.store(true, Ordering::Relaxed);
                        if let Err(err) = core.restore_inner().await {
                            warn!("restoring the session after a failed switch failed: {err:#}");
                        }
                    } else if let Err(err) = core.apply_on_screen(true).await {
                        warn!("setting the presence after a failed switch failed: {err:#}");
                    }
                    Err(err.context(diddy_i18n::t!("The account could not be opened.")))
                }
            }
        })
    }

    /// Starts a core for the signed-in account `id` that is not on screen,
    /// to sync in the background (#67). The caller drains its events and
    /// calls [`Core::restore`] on it. It runs on a small runtime and never
    /// checks for updates; switching to it hands it over as it is.
    pub fn open_in_background(&self, id: String) -> CoreFuture<BackgroundAccount> {
        let paths = self.inner.paths.clone();
        let runtime = self.inner.runtime.clone();
        self.run(async move {
            if id == paths.account_id() || !accounts::is_valid_id(&id) {
                bail!(diddy_i18n::t!("Invalid connection id."));
            }
            let paths = crate::tasks::task::spawn_blocking(move || {
                accounts::load(&paths.accounts_file())
                    .get(&id)
                    .map(|_| paths.for_account(&id))
            })
            .await
            .map_err(crate::tasks::error)?
            .context(diddy_i18n::t!("This connection does not exist (any more)."))?;
            let (core, events) = Core::with_shared_runtime(paths, runtime, false);
            core.set_update_checks(false);
            // Signs in as offline: it is not on screen.
            core.inner.on_screen.store(false, Ordering::Relaxed);
            Ok(BackgroundAccount { core, events })
        })
    }

    /// Stops this core's session without signing out, as switching away
    /// from it does: for an account in the background that is deleted or no
    /// longer kept running.
    pub fn shut_down(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let _session = core.inner.session_change.lock().await;
            core.inner.registration.lock().await.take();
            if let Err(err) = core.oauth_cancel().await {
                warn!("cancelling the browser login failed: {err:#}");
            }
            core.close_session().await;
            Ok(())
        })
    }

    /// [`Self::enter_background`] in a task of its own, so that the account
    /// coming on screen does not wait for it. The task keeps `session`, this
    /// core's session lock: a switch back, or stopping the account, waits until
    /// the call is left and the old watchers are closed.
    fn spawn_enter_background(&self, session: OwnedMutexGuard<()>) {
        let leaving = self.clone();
        self.spawn(async move {
            let _session = session;
            leaving.enter_background().await;
        });
    }

    /// Hands this core to the background: the call is left (it belongs to
    /// the screen), no room is focused, UI-only caches are dropped, and
    /// updates are checked by the core on screen only. Sync, notifications and
    /// incoming calls go on.
    async fn enter_background(&self) {
        // First, as leaving a call waits for the server.
        self.set_focused_room(None);
        self.set_update_checks(false);
        self.leave_call_inner().await;
        self.leave_timelines().await;
        self.inner.threads.close();
        self.inner.thread_watch.clear();
        self.inner.members.clear();
        self.inner.space_listings.clear();
        self.inner.profiles.clear_cache();
    }

    /// Deletes the account `id`: its list entry, its stored login (session
    /// file and keychain entry) and its data directory with the encryption
    /// keys. The session is not ended on the server; the device stays in
    /// the account's device list. The original account and the one on
    /// screen cannot be deleted.
    pub fn remove_account(&self, id: String) -> CoreFuture<()> {
        let paths = self.inner.paths.clone();
        self.run(async move {
            if id == paths.account_id() {
                bail!(diddy_i18n::t!(
                    "This account is open. Switch to another one before deleting it."
                ));
            }
            if !accounts::is_valid_id(&id) {
                bail!(diddy_i18n::t!("Invalid connection id."));
            }
            crate::tasks::task::spawn_blocking(move || {
                accounts::update(&paths.accounts_file(), |registry| {
                    registry.remove(&id).map(drop)
                })?;
                info!(account = id, "deleting an account");
                let account = paths.for_account(&id);
                // Reads the file to find the keychain entry, so before the
                // directory goes.
                #[cfg(target_family = "wasm")]
                if let Ok(Some(stored)) = session::load(&account.session_file()) {
                    fs::remove_dir_all(stored.store_dir)?;
                }
                if let Err(err) = session::remove(&account.session_file()) {
                    warn!("failed to remove the session of {id}: {err:#}");
                }
                match fs::remove_dir_all(account.data_dir()) {
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                        Err(err).context(diddy_i18n::t!(
                            "The connection was removed, but its data could not be deleted."
                        ))
                    }
                    _ => Ok(()),
                }
            })
            .await
            .map_err(crate::tasks::error)?
        })
    }

    /// Notes in the registry who is signed in to this account, so the list
    /// can name it.
    pub(super) async fn record_account_login(&self) {
        let (user_id, server) = {
            let active = self.inner.active.lock().await;
            let Some(active) = active.as_ref() else {
                return;
            };
            (
                active.stored.session.meta().user_id.to_string(),
                active.stored.homeserver.clone(),
            )
        };
        let paths = self.inner.paths.clone();
        let result = crate::tasks::task::spawn_blocking(move || {
            accounts::update(&paths.accounts_file(), |registry| {
                registry.record_login(paths.account_id(), &user_id, &server);
                Ok(())
            })
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(err)) => warn!("failed to update the account registry: {err:#}"),
            Err(err) => warn!("failed to update the account registry: {err}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppPaths;
    use crate::accounts::ORIGINAL_ID;
    use crate::service::oauth::tests::{MockServer, quit};
    use crate::service::test_homeserver::login_request;
    use anyhow::Result;
    use std::time::Duration;

    fn wait<T>(command: CoreFuture<T>) -> Result<T> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(command)
    }

    fn ids(core: &Core) -> Vec<String> {
        wait(core.connection_profiles())
            .unwrap()
            .into_iter()
            .map(|profile| profile.id)
            .collect()
    }

    /// Adding, switching, dropping an abandoned login and deleting, without a
    /// homeserver: none of the accounts is signed in.
    #[test]
    fn add_switch_and_remove_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let root = AppPaths::in_dir(dir.path());
        let (original, _events) = Core::new(root.clone()).unwrap();
        assert_eq!(original.account_id(), ORIGINAL_ID);
        let profiles = wait(original.connection_profiles()).unwrap();
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].original && profiles[0].current && !profiles[0].signed_in);

        assert!(wait(original.add_account("http://example.org".into())).is_err());
        let added = wait(original.add_account("example.org".into())).unwrap();
        assert_eq!(added.server, "example.org");
        assert!(!added.current && !added.original);
        let added_dir = root.for_account(&added.id).data_dir().to_path_buf();
        assert!(added_dir.is_dir());
        assert_eq!(ids(&original), [ORIGINAL_ID, added.id.as_str()]);

        assert!(wait(original.switch_account(ORIGINAL_ID.into(), None, true)).is_err());
        assert!(wait(original.switch_account("0".repeat(32), None, true)).is_err());
        // Only an account that exists can be started in the background.
        assert!(wait(original.open_in_background("0".repeat(32))).is_err());
        assert!(wait(original.open_in_background(ORIGINAL_ID.into())).is_err());
        assert!(wait(original.open_in_background("../x".into())).is_err());
        let background = wait(original.open_in_background(added.id.clone())).unwrap();
        assert_eq!(background.core.account_id(), added.id);
        // A running core must belong to the account switched to.
        assert!(
            wait(original.switch_account(added.id.clone(), Some(original.clone()), true)).is_err()
        );
        let switched =
            wait(original.switch_account(added.id.clone(), Some(background.core.clone()), true))
                .unwrap();
        // Signed out, the original account does not stay running.
        assert!(!switched.left_running);
        assert!(switched.events.is_none());
        let other = switched.core;
        assert_eq!(other.account_id(), added.id);
        assert_eq!(switched.profile.id, added.id);
        assert!(switched.profile.current && !switched.profile.signed_in);
        assert_eq!(accounts::load(&root.accounts_file()).active(), added.id);
        assert_eq!(accounts::startup_paths(&root).account_id(), added.id);

        // Neither the original nor the open account can be deleted.
        assert!(wait(other.remove_account(ORIGINAL_ID.into())).is_err());
        assert!(wait(other.remove_account(added.id.clone())).is_err());
        assert!(wait(other.remove_account("../x".into())).is_err());

        // Leaving an account that was never signed in to drops it.
        let back = wait(other.switch_account(ORIGINAL_ID.into(), None, true)).unwrap();
        assert!(back.events.is_some() && !back.left_running);
        let original = back.core;
        assert_eq!(original.account_id(), ORIGINAL_ID);
        assert_eq!(ids(&original), [ORIGINAL_ID]);
        assert!(!added_dir.exists());

        // Deleting removes the entry and the directory.
        let added = wait(original.add_account("https://example.org".into())).unwrap();
        let added_dir = root.for_account(&added.id).data_dir().to_path_buf();
        std::fs::write(added_dir.join("presence.json"), "{}").unwrap();
        wait(original.remove_account(added.id.clone())).unwrap();
        assert_eq!(ids(&original), [ORIGINAL_ID]);
        assert!(!added_dir.exists());
        assert!(wait(original.remove_account(added.id)).is_err());
        assert!(root.data_dir().is_dir());
    }

    /// The signed-in original account, and a second one to switch to.
    fn signed_in_and_another(
        server: &MockServer,
        paths: &AppPaths,
    ) -> (Core, async_channel::Receiver<CoreEvent>, String) {
        let (core, events) = Core::new(paths.clone()).unwrap();
        wait(core.login(login_request(server.url.clone()))).unwrap();
        let added = wait(core.add_account("example.org".into())).unwrap();
        (core, events, added.id)
    }

    /// `command`'s result, unless it is still not there after `limit`.
    fn within<T>(limit: Duration, command: &mut CoreFuture<T>) -> Option<Result<T>> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { tokio::time::timeout(limit, command).await.ok() })
    }

    #[test]
    fn a_running_account_tidies_up_after_the_switch_and_a_switch_back_waits_for_it() {
        let server = MockServer::start();
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::in_dir(dir.path());
        let (core, _events, added) = signed_in_and_another(&server, &paths);
        // The old account cannot finish tidying up while this is held.
        let tidying = core.inner.timelines.hold_subscriptions();

        let mut switch = core.switch_account(added.clone(), None, true);
        let switched = within(Duration::from_secs(60), &mut switch)
            .expect("the switch waits for the account left")
            .unwrap();
        assert!(switched.left_running);
        assert!(!core.is_on_screen() && switched.core.is_on_screen());
        assert_eq!(accounts::load(&paths.accounts_file()).active(), added);
        assert!(core.inner.session_change.try_lock().is_err());

        let mut back = switched
            .core
            .switch_account(ORIGINAL_ID.into(), Some(core.clone()), true);
        assert!(within(Duration::from_millis(200), &mut back).is_none());
        assert!(!core.is_on_screen());

        drop(tidying);
        wait(back).unwrap();
        assert!(core.is_on_screen());
        assert!(core.inner.session_change.try_lock().is_ok());
        quit(core);
    }

    /// Needs a directory that cannot be written to, which Windows has no
    /// simple way to make.
    #[cfg(unix)]
    #[test]
    fn a_failed_switch_leaves_a_running_account_as_it_was() {
        use std::os::unix::fs::PermissionsExt as _;

        let server = MockServer::start();
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::in_dir(dir.path());
        let (core, _events, added) = signed_in_and_another(&server, &paths);
        let directory = paths.accounts_file().parent().unwrap().to_path_buf();
        let set_mode = |mode| {
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        // Would block the switch, should it tidy up before it has succeeded.
        let tidying = core.inner.timelines.hold_subscriptions();

        set_mode(0o500);
        // Root writes there all the same.
        if std::fs::write(directory.join("probe"), "").is_err() {
            let mut switch = core.switch_account(added, None, true);
            let failed = within(Duration::from_secs(60), &mut switch)
                .expect("the switch waits for the account it stays on");
            set_mode(0o700);
            assert!(failed.is_err());
            assert!(core.is_on_screen());
            assert!(core.inner.session_change.try_lock().is_ok());
            assert_eq!(accounts::load(&paths.accounts_file()).active(), ORIGINAL_ID);
        }
        set_mode(0o700);

        drop(tidying);
        quit(core);
    }
}
