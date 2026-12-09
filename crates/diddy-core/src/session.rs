use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use matrix_sdk::SessionMeta;
use matrix_sdk::authentication::SessionTokens;
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::ruma::{OwnedDeviceId, OwnedUserId};
use rand::distr::{Alphanumeric, SampleString};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::keychain::{Keychain, KeychainSecrets, OsKeychain};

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

/// The on-disk session file.
///
/// When `secrets_in_keychain` is set, the file holds metadata only and the
/// secrets live in the OS keychain. Files written by older versions — and
/// files written while the keychain was unavailable — carry the secrets
/// directly and leave the flag unset, so both formats load.
#[derive(Serialize, Deserialize)]
struct SessionFile {
    homeserver: String,
    store_dir: PathBuf,
    session: FileSession,
    #[serde(default)]
    secrets_in_keychain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store_passphrase: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct FileSession {
    user_id: OwnedUserId,
    device_id: OwnedDeviceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
}

/// The keychain account of a session: user id plus device id, so that
/// several profiles under one service name do not collide.
fn keychain_account(user_id: &str, device_id: &str) -> String {
    format!("{user_id}/{device_id}")
}

/// Reads the stored session, fetching its secrets from the OS keychain
/// when the file says they live there.
pub fn load(path: &Path) -> Result<Option<StoredSession>> {
    load_with(&OsKeychain, path)
}

fn load_with(keychain: &dyn Keychain, path: &Path) -> Result<Option<StoredSession>> {
    let Some(file) = read_file(path)? else {
        return Ok(None);
    };
    let account = keychain_account(
        file.session.user_id.as_str(),
        file.session.device_id.as_str(),
    );

    let (access_token, refresh_token, store_passphrase) = if file.secrets_in_keychain {
        let secrets = keychain
            .load(&account)?
            .with_context(|| format!("no secrets for {account} in the OS keychain"))?;
        (
            secrets.access_token,
            secrets.refresh_token,
            secrets.store_passphrase,
        )
    } else {
        (
            file.session
                .access_token
                .with_context(|| format!("{} has no access token", path.display()))?,
            file.session.refresh_token,
            file.store_passphrase
                .with_context(|| format!("{} has no store passphrase", path.display()))?,
        )
    };

    Ok(Some(StoredSession {
        homeserver: file.homeserver,
        store_dir: file.store_dir,
        store_passphrase,
        session: MatrixSession {
            meta: SessionMeta {
                user_id: file.session.user_id,
                device_id: file.session.device_id,
            },
            tokens: SessionTokens {
                access_token,
                refresh_token,
            },
        },
    }))
}

/// Writes the session: the secrets go to the OS keychain when it is
/// available and into the 0600 file otherwise, so a session is never lost.
/// Saving also migrates files that still carry secrets.
pub fn save(path: &Path, session: &StoredSession) -> Result<()> {
    save_with(&OsKeychain, path, session)
}

fn save_with(keychain: &dyn Keychain, path: &Path, session: &StoredSession) -> Result<()> {
    let account = keychain_account(
        session.session.meta.user_id.as_str(),
        session.session.meta.device_id.as_str(),
    );
    let secrets = KeychainSecrets {
        access_token: session.session.tokens.access_token.clone(),
        refresh_token: session.session.tokens.refresh_token.clone(),
        store_passphrase: session.store_passphrase.clone(),
    };
    let in_keychain = match keychain.store(&account, &secrets) {
        Ok(()) => true,
        Err(err) => {
            // Headless or without a Secret Service: keep the session alive
            // by storing the secrets in the file, as before.
            warn!("OS keychain unavailable, keeping the session secrets in the file: {err:#}");
            false
        }
    };
    write_file(path, session, in_keychain)
}

/// Deletes the session file and the keychain entry that belongs to it.
pub fn remove(path: &Path) -> Result<()> {
    remove_with(&OsKeychain, path)
}

fn remove_with(keychain: &dyn Keychain, path: &Path) -> Result<()> {
    // The account is only known from the file, so read it before deleting.
    match read_file(path) {
        Ok(Some(file)) => {
            let account = keychain_account(
                file.session.user_id.as_str(),
                file.session.device_id.as_str(),
            );
            if let Err(err) = keychain.delete(&account) {
                // Best effort: a stale keychain entry is harmless.
                warn!("failed to delete the keychain entry for {account}: {err:#}");
            }
        }
        Ok(None) => {}
        Err(err) => warn!(
            "failed to read {} before removing it: {err:#}",
            path.display()
        ),
    }
    match fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

fn read_file(path: &Path) -> Result<Option<SessionFile>> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    let file = serde_json::from_slice(&data)
        .with_context(|| format!("{} is not a valid session", path.display()))?;
    Ok(Some(file))
}

/// Writes atomically and readable by the owner only.
fn write_file(path: &Path, session: &StoredSession, in_keychain: bool) -> Result<()> {
    let contents = if in_keychain {
        SessionFile {
            homeserver: session.homeserver.clone(),
            store_dir: session.store_dir.clone(),
            session: FileSession {
                user_id: session.session.meta.user_id.clone(),
                device_id: session.session.meta.device_id.clone(),
                access_token: None,
                refresh_token: None,
            },
            secrets_in_keychain: true,
            store_passphrase: None,
        }
    } else {
        SessionFile {
            homeserver: session.homeserver.clone(),
            store_dir: session.store_dir.clone(),
            session: FileSession {
                user_id: session.session.meta.user_id.clone(),
                device_id: session.session.meta.device_id.clone(),
                access_token: Some(session.session.tokens.access_token.clone()),
                refresh_token: session.session.tokens.refresh_token.clone(),
            },
            secrets_in_keychain: false,
            store_passphrase: Some(session.store_passphrase.clone()),
        }
    };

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
        file.write_all(&serde_json::to_vec_pretty(&contents)?)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn random_string(len: usize) -> String {
    Alphanumeric.sample_string(&mut rand::rng(), len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use matrix_sdk::authentication::SessionTokens;
    use matrix_sdk::{SessionMeta, ruma::owned_device_id, ruma::owned_user_id};
    use std::collections::HashMap;
    use std::sync::Mutex;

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

    const ACCOUNT: &str = "@alice:example.org/DEVICE";

    /// In-memory fake of the OS keychain.
    #[derive(Default)]
    struct MemoryKeychain {
        entries: Mutex<HashMap<String, KeychainSecrets>>,
    }

    impl Keychain for MemoryKeychain {
        fn store(&self, account: &str, secrets: &KeychainSecrets) -> Result<()> {
            self.entries
                .lock()
                .expect("test mutex")
                .insert(account.to_owned(), secrets.clone());
            Ok(())
        }

        fn load(&self, account: &str) -> Result<Option<KeychainSecrets>> {
            Ok(self
                .entries
                .lock()
                .expect("test mutex")
                .get(account)
                .cloned())
        }

        fn delete(&self, account: &str) -> Result<()> {
            self.entries.lock().expect("test mutex").remove(account);
            Ok(())
        }
    }

    /// A keychain that cannot be reached, like a headless machine without a
    /// Secret Service.
    struct UnavailableKeychain;

    impl Keychain for UnavailableKeychain {
        fn store(&self, _account: &str, _secrets: &KeychainSecrets) -> Result<()> {
            bail!("the OS keychain is not available")
        }

        fn load(&self, _account: &str) -> Result<Option<KeychainSecrets>> {
            bail!("the OS keychain is not available")
        }

        fn delete(&self, _account: &str) -> Result<()> {
            bail!("the OS keychain is not available")
        }
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("diddy-session-{}", random_string(8)))
    }

    #[test]
    fn save_and_load_round_trip_through_keychain() {
        let dir = temp_dir();
        let path = dir.join("session.json");
        let keychain = MemoryKeychain::default();
        assert!(load_with(&keychain, &path).unwrap().is_none());

        let stored = sample(&dir);
        save_with(&keychain, &path, &stored).unwrap();

        // The file holds metadata only; the secrets are in the keychain.
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("secret-token"));
        assert!(!text.contains(&stored.store_passphrase));
        assert!(text.contains("\"secrets_in_keychain\": true"));

        let loaded = load_with(&keychain, &path)
            .unwrap()
            .expect("session was saved");
        assert_eq!(loaded.session, stored.session);
        assert_eq!(loaded.store_passphrase, stored.store_passphrase);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        remove_with(&keychain, &path).unwrap();
        remove_with(&keychain, &path).unwrap();
        assert!(load_with(&keychain, &path).unwrap().is_none());
        assert!(keychain.entries.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn falls_back_to_file_when_keychain_is_unavailable() {
        let dir = temp_dir();
        let path = dir.join("session.json");
        let stored = sample(&dir);

        save_with(&UnavailableKeychain, &path, &stored).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("secret-token"));
        assert!(!text.contains("\"secrets_in_keychain\": true"));

        // The session survives without a keychain.
        let loaded = load_with(&UnavailableKeychain, &path)
            .unwrap()
            .expect("session was saved");
        assert_eq!(loaded.session, stored.session);
        assert_eq!(loaded.store_passphrase, stored.store_passphrase);

        remove_with(&UnavailableKeychain, &path).unwrap();
        assert!(load_with(&UnavailableKeychain, &path).unwrap().is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migrates_a_file_that_still_carries_secrets() {
        let dir = temp_dir();
        let path = dir.join("session.json");
        let stored = sample(&dir);

        // The old format: everything in the file, no flag.
        let old = serde_json::json!({
            "homeserver": stored.homeserver,
            "store_dir": stored.store_dir,
            "store_passphrase": stored.store_passphrase,
            "session": {
                "user_id": "@alice:example.org",
                "device_id": "DEVICE",
                "access_token": "secret-token",
                "refresh_token": "secret-refresh",
            },
        });
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, serde_json::to_vec_pretty(&old).unwrap()).unwrap();

        // Loads as before...
        let keychain = MemoryKeychain::default();
        let loaded = load_with(&keychain, &path)
            .unwrap()
            .expect("old session loads");
        assert_eq!(loaded.session.tokens.access_token, "secret-token");
        assert_eq!(
            loaded.session.tokens.refresh_token.as_deref(),
            Some("secret-refresh")
        );

        // ...and the next save moves the secrets into the keychain.
        save_with(&keychain, &path, &loaded).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("secret-token"));
        assert!(text.contains("\"secrets_in_keychain\": true"));
        let secrets = keychain
            .entries
            .lock()
            .unwrap()
            .get(ACCOUNT)
            .cloned()
            .expect("migrated secrets");
        assert_eq!(secrets.access_token, "secret-token");
        assert_eq!(secrets.refresh_token.as_deref(), Some("secret-refresh"));

        let loaded = load_with(&keychain, &path)
            .unwrap()
            .expect("session was saved");
        assert_eq!(
            loaded.session.tokens.refresh_token.as_deref(),
            Some("secret-refresh")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn load_fails_when_the_keychain_entry_is_gone() {
        let dir = temp_dir();
        let path = dir.join("session.json");
        let stored = sample(&dir);
        let keychain = MemoryKeychain::default();
        save_with(&keychain, &path, &stored).unwrap();
        keychain.entries.lock().unwrap().remove(ACCOUNT);

        let err = load_with(&keychain, &path).unwrap_err();
        assert!(err.to_string().contains("no secrets"));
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
