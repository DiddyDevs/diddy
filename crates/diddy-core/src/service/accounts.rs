//! Several accounts in one process (#58): the `Core` commands over the
//! account registry in [`crate::accounts`].
//!
//! Every account has its own `Core` over its own data directory. Only the one
//! on screen runs: switching stops this core's session (sync, call, watchers,
//! client) without signing out and hands the UI a fresh `Core` for the other
//! account, which then restores that account's session as on start-up.

use std::fs;

use anyhow::{Context, bail};
use tracing::{info, warn};

use super::{Core, CoreFuture};
use crate::accounts::{self, ConnectionProfile};
use crate::events::CoreEvent;
use crate::session;

/// What [`Core::switch_account`] hands over: the other account's core,
/// whose events the UI must drain from now on, and its list entry.
pub struct SwitchedAccount {
    pub core: Core,
    pub events: async_channel::Receiver<CoreEvent>,
    pub profile: ConnectionProfile,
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
            tokio::task::spawn_blocking(move || {
                let registry = accounts::load(&paths.accounts_file());
                registry.profiles(paths.account_id(), |id| {
                    paths.for_account(id).session_file().exists()
                })
            })
            .await
            .context("The connection list could not be loaded.")
        })
    }

    /// Saves a new account for `server` ("Open a separate login"). Pass its
    /// id to [`Core::switch_account`] to show its sign-in.
    pub fn add_account(&self, server: String) -> CoreFuture<ConnectionProfile> {
        let paths = self.inner.paths.clone();
        self.run(async move {
            let server = accounts::normalize_server(&server)?;
            tokio::task::spawn_blocking(move || {
                let id = accounts::new_id();
                // The directory marks the account as present for the next start.
                fs::create_dir_all(paths.for_account(&id).data_dir())
                    .context("The connection could not be saved.")?;
                accounts::update(&paths.accounts_file(), |registry| {
                    let entry = registry.add(id, server)?;
                    Ok(entry.profile(paths.account_id(), false))
                })
            })
            .await?
        })
    }

    /// Switches to the account `id`: stops this account's session (it stays
    /// signed in) and returns a new `Core` for the other one. The caller
    /// replaces this core with it and calls [`Core::restore`] on it.
    ///
    /// An added account that was never signed in to is dropped when it is
    /// left, so abandoned "separate logins" do not pile up.
    pub fn switch_account(&self, id: String) -> CoreFuture<SwitchedAccount> {
        let core = self.clone();
        self.run(async move {
            let current = core.account_id();
            if id == current {
                bail!("This account is already open.");
            }
            let file = core.inner.paths.accounts_file();
            if accounts::load(&file).get(&id).is_none() {
                bail!("This connection does not exist (any more).");
            }
            info!(from = current, to = id, "switching account");
            // Sign-ins in progress belong to this account.
            core.inner.registration.lock().await.take();
            if let Err(err) = core.oauth_cancel().await {
                warn!("cancelling the browser login failed: {err:#}");
            }
            let was_active = core.stop_session().await.is_some();

            let has_session = core.inner.paths.session_file().exists();
            let switched = accounts::update(&file, |registry| {
                registry.set_active(&id)?;
                let abandoned = registry
                    .get(&current)
                    .is_some_and(|entry| accounts::is_abandoned(entry, has_session));
                if abandoned {
                    registry.remove(&current)?;
                }
                let profile = registry
                    .get(&id)
                    .context("account vanished")?
                    .profile(&id, false);
                Ok((profile, abandoned))
            })
            .and_then(|(profile, abandoned)| {
                let paths = core.inner.paths.for_account(&id);
                let signed_in = paths.session_file().exists();
                let (new_core, events) = Core::new(paths)?;
                Ok((
                    SwitchedAccount {
                        core: new_core,
                        events,
                        profile: ConnectionProfile {
                            signed_in,
                            ..profile
                        },
                    },
                    abandoned,
                ))
            });

            match switched {
                Ok((switched, abandoned)) => {
                    if abandoned {
                        info!(account = current, "dropping an account never signed in to");
                        let dir = core.inner.paths.data_dir().to_path_buf();
                        if let Err(err) = tokio::fs::remove_dir_all(&dir).await
                            && err.kind() != std::io::ErrorKind::NotFound
                        {
                            warn!("failed to delete {}: {err}", dir.display());
                        }
                    }
                    Ok(switched)
                }
                Err(err) => {
                    // Stay on this account.
                    if was_active && let Err(err) = core.restore_inner().await {
                        warn!("restoring the session after a failed switch failed: {err:#}");
                    }
                    Err(err.context("The account could not be opened."))
                }
            }
        })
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
                bail!("This account is open. Switch to another one before deleting it.");
            }
            if !accounts::is_valid_id(&id) {
                bail!("Invalid connection id.");
            }
            tokio::task::spawn_blocking(move || {
                accounts::update(&paths.accounts_file(), |registry| {
                    registry.remove(&id).map(drop)
                })?;
                info!(account = id, "deleting an account");
                let account = paths.for_account(&id);
                // Reads the file to find the keychain entry, so before the
                // directory goes.
                if let Err(err) = session::remove(&account.session_file()) {
                    warn!("failed to remove the session of {id}: {err:#}");
                }
                match fs::remove_dir_all(account.data_dir()) {
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err)
                        .context("The connection was removed, but its data could not be deleted."),
                    _ => Ok(()),
                }
            })
            .await?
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
        let result = tokio::task::spawn_blocking(move || {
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
    use anyhow::Result;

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

        assert!(wait(original.switch_account(ORIGINAL_ID.into())).is_err());
        assert!(wait(original.switch_account("0".repeat(32))).is_err());
        let switched = wait(original.switch_account(added.id.clone())).unwrap();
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
        let back = wait(other.switch_account(ORIGINAL_ID.into())).unwrap();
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
}
