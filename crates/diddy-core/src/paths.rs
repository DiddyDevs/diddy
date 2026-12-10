use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::ProjectDirs;

#[derive(Clone, Debug)]
pub struct AppPaths {
    data: PathBuf,
}

impl AppPaths {
    /// `~/.local/share/diddy`, `~/Library/Application Support/app.diddy.Diddy`
    /// or `%APPDATA%\diddy\Diddy\data`.
    pub fn from_system() -> Result<Self> {
        let dirs = ProjectDirs::from("app", "diddy", "Diddy").context("no home directory")?;
        Ok(Self::in_dir(dirs.data_dir()))
    }

    pub fn in_dir(data: impl AsRef<Path>) -> Self {
        Self {
            data: data.as_ref().to_path_buf(),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    pub fn session_file(&self) -> PathBuf {
        self.data.join("session.json")
    }

    /// The user's selected presence and optional status message.
    pub fn presence_file(&self) -> PathBuf {
        self.data.join("presence.json")
    }

    /// User preferences, see [`crate::settings`].
    pub fn settings_file(&self) -> PathBuf {
        self.data.join("settings.json")
    }

    /// OAuth client ids registered per issuer, see [`crate::oauth::ClientIds`].
    pub fn oauth_clients_file(&self) -> PathBuf {
        self.data.join("oauth_clients.json")
    }

    /// One encrypted SQLite store per login lives below this directory.
    pub fn stores_dir(&self) -> PathBuf {
        self.data.join("stores")
    }
}
