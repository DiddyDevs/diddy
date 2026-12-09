use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use matrix_sdk::authentication::matrix::MatrixSession;
use rand::distr::{Alphanumeric, SampleString};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct StoredSession {
    /// Resolved homeserver URL (after `.well-known` discovery).
    pub homeserver: String,
    pub store_dir: PathBuf,
    pub store_passphrase: String,
    pub session: MatrixSession,
}

impl std::fmt::Debug for StoredSession {
    // Keeps tokens and the passphrase out of logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredSession")
            .field("homeserver", &self.homeserver)
            .field("store_dir", &self.store_dir)
            .field("user_id", &self.session.meta.user_id)
            .finish_non_exhaustive()
    }
}

pub fn load(path: &Path) -> Result<Option<StoredSession>> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    let session = serde_json::from_slice(&data)
        .with_context(|| format!("{} is not a valid session", path.display()))?;
    Ok(Some(session))
}

/// Writes atomically and readable by the owner only.
pub fn save(path: &Path, session: &StoredSession) -> Result<()> {
    let dir = path
        .parent()
        .context("session file has no parent directory")?;
    fs::create_dir_all(dir)?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(session)?)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

pub fn random_string(len: usize) -> String {
    Alphanumeric.sample_string(&mut rand::rng(), len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::authentication::SessionTokens;
    use matrix_sdk::{SessionMeta, ruma::owned_device_id, ruma::owned_user_id};

    fn sample(dir: &Path) -> StoredSession {
        StoredSession {
            homeserver: "https://matrix.example.org/".into(),
            store_dir: dir.join("stores/abc"),
            store_passphrase: random_string(32),
            session: MatrixSession {
                meta: SessionMeta {
                    user_id: owned_user_id!("@alice:example.org"),
                    device_id: owned_device_id!("DEVICE"),
                },
                tokens: SessionTokens {
                    access_token: "secret-token".into(),
                    refresh_token: None,
                },
            },
        }
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("diddy-session-{}", random_string(8)));
        let path = dir.join("session.json");
        assert!(load(&path).unwrap().is_none());

        let stored = sample(&dir);
        save(&path, &stored).unwrap();
        let loaded = load(&path).unwrap().expect("session was saved");
        assert_eq!(loaded.session, stored.session);
        assert_eq!(loaded.store_passphrase, stored.store_passphrase);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        remove(&path).unwrap();
        remove(&path).unwrap();
        assert!(load(&path).unwrap().is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn debug_hides_secrets() {
        let stored = sample(Path::new("/tmp"));
        let text = format!("{stored:?}");
        assert!(!text.contains("secret-token"));
        assert!(!text.contains(&stored.store_passphrase));
    }
}
