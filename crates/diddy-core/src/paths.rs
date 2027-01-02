use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::ProjectDirs;

/// The folder of the stores in the data directory of an account.
pub(crate) const STORES: &str = "stores";

/// Where Diddy keeps its files. The data directory of the first account is
/// the profile root itself (that is where a single-account Diddy kept
/// everything); every further account lives in `accounts/<id>/` below it.
/// App-wide files (settings, the account registry) are always in the root.
#[derive(Clone, Debug)]
pub struct AppPaths {
    data: PathBuf,
    root: PathBuf,
    account: String,
}

impl AppPaths {
    /// `~/.local/share/diddy`, `~/Library/Application Support/app.diddy.Diddy`
    /// or `%APPDATA%\diddy\Diddy\data`.
    pub fn from_system() -> Result<Self> {
        let dirs = ProjectDirs::from("app", "diddy", "Diddy").context("no home directory")?;
        Ok(Self::in_dir(dirs.data_dir()))
    }

    pub fn in_dir(data: impl AsRef<Path>) -> Self {
        let data = data.as_ref().to_path_buf();
        Self {
            root: data.clone(),
            data,
            account: crate::accounts::ORIGINAL_ID.to_owned(),
        }
    }

    /// The paths of the account `id` of the same profile, see
    /// [`crate::accounts`]. The original account is the root itself.
    pub fn for_account(&self, id: &str) -> Self {
        let data = if id == crate::accounts::ORIGINAL_ID {
            self.root.clone()
        } else {
            self.accounts_dir().join(id)
        };
        Self {
            data,
            root: self.root.clone(),
            account: id.to_owned(),
        }
    }

    pub(crate) fn has_session(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        {
            self.session_file().exists()
        }
        #[cfg(target_family = "wasm")]
        {
            crate::browser_storage::read(self.session_file()).is_ok()
        }
    }

    /// The id of the account these paths belong to.
    pub fn account_id(&self) -> &str {
        &self.account
    }

    /// The profile root: the system data directory or `DIDDY_PROFILE_DIR`.
    pub fn root_dir(&self) -> &Path {
        &self.root
    }

    /// The registry of accounts, see [`crate::accounts`]. App-wide.
    pub fn accounts_file(&self) -> PathBuf {
        self.root.join("accounts.json")
    }

    /// The data directories of all accounts but the original one.
    pub fn accounts_dir(&self) -> PathBuf {
        self.root.join("accounts")
    }

    /// The data directory of this account.
    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    pub fn session_file(&self) -> PathBuf {
        self.data.join("session.json")
    }

    /// What the welcome guide remembers, see [`crate::onboarding`].
    pub fn onboarding_file(&self) -> PathBuf {
        self.data.join("onboarding.json")
    }

    /// The user's selected presence and optional status message.
    pub fn presence_file(&self) -> PathBuf {
        self.data.join("presence.json")
    }

    /// What the user has written into message fields and not sent.
    pub fn drafts_file(&self) -> PathBuf {
        self.data.join("drafts.json")
    }

    /// Where this account opens after a restart.
    pub fn last_place_file(&self) -> PathBuf {
        self.data.join("last-place.json")
    }

    /// Belong to who is signed in, not to the account's place in the app:
    /// whoever signs in here next has to start without them.
    pub(crate) fn personal_files(&self) -> [PathBuf; 3] {
        [
            self.drafts_file(),
            self.presence_file(),
            self.last_place_file(),
        ]
    }

    /// User preferences, see [`crate::settings`]. App-wide: the same for
    /// every account.
    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// The main window's size, position and maximised state, see
    /// [`crate::window_state`]. App-wide.
    pub fn window_state_file(&self) -> PathBuf {
        self.root.join("window-state.json")
    }

    /// OAuth client ids registered per issuer, see [`crate::oauth::ClientIds`].
    pub fn oauth_clients_file(&self) -> PathBuf {
        self.data.join("oauth_clients.json")
    }

    /// One encrypted SQLite store per login lives below this directory.
    pub fn stores_dir(&self) -> PathBuf {
        self.data.join(STORES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_original_account_lives_in_the_root() {
        let root = AppPaths::in_dir("/data");
        assert_eq!(root.account_id(), crate::accounts::ORIGINAL_ID);
        let original = root.for_account(crate::accounts::ORIGINAL_ID);
        assert_eq!(original.data_dir(), Path::new("/data"));
        assert_eq!(original.session_file(), Path::new("/data/session.json"));
    }

    #[test]
    fn further_accounts_have_their_own_directory() {
        let id = "0123456789abcdef0123456789abcdef";
        let account = AppPaths::in_dir("/data").for_account(id);
        assert_eq!(account.account_id(), id);
        let dir = Path::new("/data/accounts").join(id);
        assert_eq!(account.data_dir(), dir);
        assert_eq!(account.session_file(), dir.join("session.json"));
        assert_eq!(account.stores_dir(), dir.join("stores"));
        assert_eq!(
            account.personal_files(),
            [
                dir.join("drafts.json"),
                dir.join("presence.json"),
                dir.join("last-place.json")
            ]
        );
        // App-wide files stay in the root.
        assert_eq!(account.settings_file(), Path::new("/data/settings.json"));
        assert_eq!(
            account.window_state_file(),
            Path::new("/data/window-state.json")
        );
        assert_eq!(account.accounts_file(), Path::new("/data/accounts.json"));
        assert_eq!(account.root_dir(), Path::new("/data"));
    }
}
