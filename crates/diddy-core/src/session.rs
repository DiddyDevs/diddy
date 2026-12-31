#[cfg(target_family = "wasm")]
use crate::browser_storage as fs;
#[cfg(not(target_family = "wasm"))]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use matrix_sdk::SessionMeta;
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::authentication::oauth::{ClientId, OAuthSession, UserSession};
use matrix_sdk::authentication::{AuthSession, SessionTokens};
use matrix_sdk::ruma::{OwnedDeviceId, OwnedUserId};
use rand::distr::{Alphanumeric, SampleString};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::keychain::{Keychain, KeychainSecrets, app_keychain};
use crate::paths::STORES;

#[derive(Clone)]
pub struct StoredSession {
    /// Resolved homeserver URL (after `.well-known` discovery).
    pub homeserver: String,
    pub store_dir: PathBuf,
    pub store_passphrase: String,
    pub session: StoredAuth,
}

/// How a session authenticates: classic Matrix access tokens, or OAuth 2.0
/// tokens issued to a registered client (MSC3861, "next-gen auth").
#[derive(Clone, PartialEq)]
pub enum StoredAuth {
    Matrix(MatrixSession),
    OAuth {
        /// The client id the issuer registered for Diddy; refreshing tokens
        /// and revoking them on logout need it.
        client_id: String,
        meta: SessionMeta,
        tokens: SessionTokens,
    },
}

impl StoredAuth {
    pub fn meta(&self) -> &SessionMeta {
        match self {
            Self::Matrix(session) => &session.meta,
            Self::OAuth { meta, .. } => meta,
        }
    }

    pub fn tokens(&self) -> &SessionTokens {
        match self {
            Self::Matrix(session) => &session.tokens,
            Self::OAuth { tokens, .. } => tokens,
        }
    }

    /// The same session with new tokens, as after a token refresh.
    pub fn with_tokens(&self, tokens: SessionTokens) -> Self {
        match self {
            Self::Matrix(session) => Self::Matrix(MatrixSession {
                meta: session.meta.clone(),
                tokens,
            }),
            Self::OAuth {
                client_id, meta, ..
            } => Self::OAuth {
                client_id: client_id.clone(),
                meta: meta.clone(),
                tokens,
            },
        }
    }

    pub fn is_oauth(&self) -> bool {
        matches!(self, Self::OAuth { .. })
    }

    /// What `Client::restore_session` takes.
    pub fn auth_session(&self) -> AuthSession {
        match self {
            Self::Matrix(session) => AuthSession::Matrix(session.clone()),
            Self::OAuth {
                client_id,
                meta,
                tokens,
            } => AuthSession::OAuth(Box::new(OAuthSession {
                client_id: ClientId::new(client_id.clone()),
                user: UserSession {
                    meta: meta.clone(),
                    tokens: tokens.clone(),
                },
            })),
        }
    }
}

impl std::fmt::Debug for StoredAuth {
    // Never prints the tokens.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = if self.is_oauth() { "OAuth" } else { "Matrix" };
        f.debug_struct("StoredAuth")
            .field("kind", &kind)
            .field("user_id", &self.meta().user_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for StoredSession {
    // Keeps tokens and the passphrase out of logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredSession")
            .field("homeserver", &self.homeserver)
            .field("store_dir", &self.store_dir)
            .field("user_id", &self.session.meta().user_id)
            .field("oauth", &self.session.is_oauth())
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
    /// Set for OAuth sessions and absent in every file written before OAuth
    /// support, which is how old files keep loading as Matrix sessions. The
    /// client id identifies Diddy to the issuer; it is not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth_client_id: Option<String>,
}

/// The keychain account of a session: user id plus device id, so that
/// several profiles under one service name do not collide.
fn keychain_account(user_id: &str, device_id: &str) -> String {
    format!("{user_id}/{device_id}")
}

/// Where the store of the session in the file `session` is now. The file has the whole path from
/// the day of the sign-in, but iOS moves the data of an app to a folder with another name at every
/// update, and a profile can be copied: the store beside the file is the one that belongs to it.
fn moved_store(session: &Path, stored: PathBuf) -> PathBuf {
    let beside = match (session.parent(), stored.file_name()) {
        (Some(data), Some(name)) => data.join(STORES).join(name),
        _ => return stored,
    };
    if beside.is_dir() { beside } else { stored }
}

/// Reads the stored session, fetching its secrets from the OS keychain
/// when the file says they live there.
pub fn load(path: &Path) -> Result<Option<StoredSession>> {
    load_with(app_keychain(), path)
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

    let meta = SessionMeta {
        user_id: file.session.user_id,
        device_id: file.session.device_id,
    };
    let tokens = SessionTokens {
        access_token,
        refresh_token,
    };
    let session = match file.session.oauth_client_id {
        Some(client_id) => StoredAuth::OAuth {
            client_id,
            meta,
            tokens,
        },
        None => StoredAuth::Matrix(MatrixSession { meta, tokens }),
    };
    Ok(Some(StoredSession {
        homeserver: file.homeserver,
        store_dir: moved_store(path, file.store_dir),
        store_passphrase,
        session,
    }))
}

fn names_session(path: &Path, file: SessionFile, loaded: &StoredSession) -> bool {
    let meta = loaded.session.meta();
    file.session.user_id == meta.user_id
        && file.session.device_id == meta.device_id
        && file.homeserver == loaded.homeserver
        && moved_store(path, file.store_dir) == loaded.store_dir
}

/// Whether the file at `path` still names the session that [`load`] gave. The keychain is not
/// asked again: only a client of that session changes its secrets.
#[cfg(not(target_family = "wasm"))]
pub fn is_current(path: &Path, loaded: Option<&StoredSession>) -> bool {
    match (read_file(path), loaded) {
        (Ok(None), None) => true,
        (Ok(Some(file)), Some(loaded)) => names_session(path, file, loaded),
        _ => false,
    }
}

// A refresh must hold this from the identity check through both writes.
// Accounts can share a keychain entry even when their file paths differ.
static PERSISTENCE: Mutex<()> = Mutex::new(());

/// Writes the session: the secrets go to the OS keychain when it is
/// available and into the 0600 file otherwise, so a session is never lost.
/// Saving also migrates files that still carry secrets.
pub fn save(path: &Path, session: &StoredSession) -> Result<()> {
    save_with(app_keychain(), path, session)
}

fn save_with(keychain: &dyn Keychain, path: &Path, session: &StoredSession) -> Result<()> {
    let _guard = PERSISTENCE.lock().unwrap_or_else(|err| err.into_inner());
    let in_keychain = match store_secrets(keychain, session) {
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

fn store_secrets(keychain: &dyn Keychain, session: &StoredSession) -> Result<()> {
    let meta = session.session.meta();
    let tokens = session.session.tokens();
    let account = keychain_account(meta.user_id.as_str(), meta.device_id.as_str());
    let secrets = KeychainSecrets {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        store_passphrase: session.store_passphrase.clone(),
    };
    keychain.store(&account, &secrets)
}

/// Persists tokens the server rotated, if the file still belongs to that
/// session: a refresh that finishes during logout, or after another sign-in,
/// must not bring the old session back.
pub fn save_refreshed(path: &Path, session: &StoredSession, tokens: SessionTokens) -> Result<()> {
    save_refreshed_with(app_keychain(), path, session, tokens)
}

fn save_refreshed_with(
    keychain: &dyn Keychain,
    path: &Path,
    session: &StoredSession,
    tokens: SessionTokens,
) -> Result<()> {
    let _guard = PERSISTENCE.lock().unwrap_or_else(|err| err.into_inner());
    let Some(file) = read_file(path)? else {
        return Ok(());
    };
    let in_keychain = file.secrets_in_keychain;
    if !names_session(path, file, session) {
        return Ok(());
    }
    let refreshed = StoredSession {
        session: session.session.with_tokens(tokens),
        ..session.clone()
    };
    // Rotation changes only secrets. Never retry a failed keychain write in plaintext.
    if in_keychain {
        store_secrets(keychain, &refreshed)
    } else {
        write_file(path, &refreshed, false)
    }
}

/// Deletes the session file and the keychain entry that belongs to it.
pub fn remove(path: &Path) -> Result<()> {
    remove_with(app_keychain(), path)
}

fn remove_with(keychain: &dyn Keychain, path: &Path) -> Result<()> {
    let _guard = PERSISTENCE.lock().unwrap_or_else(|err| err.into_inner());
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
    let meta = session.session.meta();
    let tokens = session.session.tokens();
    let oauth_client_id = match &session.session {
        StoredAuth::Matrix(_) => None,
        StoredAuth::OAuth { client_id, .. } => Some(client_id.clone()),
    };
    let contents = SessionFile {
        homeserver: session.homeserver.clone(),
        store_dir: session.store_dir.clone(),
        session: FileSession {
            user_id: meta.user_id.clone(),
            device_id: meta.device_id.clone(),
            access_token: (!in_keychain).then(|| tokens.access_token.clone()),
            refresh_token: if in_keychain {
                None
            } else {
                tokens.refresh_token.clone()
            },
            oauth_client_id,
        },
        secrets_in_keychain: in_keychain,
        store_passphrase: (!in_keychain).then(|| session.store_passphrase.clone()),
    };
    #[cfg(target_family = "wasm")]
    let bytes = serde_json::to_vec(&contents)?;
    #[cfg(not(target_family = "wasm"))]
    let bytes = serde_json::to_vec_pretty(&contents)?;
    crate::private_file::write(path, bytes)?;
    Ok(())
}

pub fn random_string(len: usize) -> String {
    Alphanumeric.sample_string(&mut rand::rng(), len)
}

#[cfg(test)]
mod spec;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use anyhow::bail;
    use matrix_sdk::authentication::{AuthSession, SessionTokens};
    use matrix_sdk::{SessionMeta, ruma::owned_device_id, ruma::owned_user_id};
    use std::collections::HashMap;
    use std::sync::mpsc;

    fn sample(dir: &Path) -> StoredSession {
        StoredSession {
            homeserver: "https://matrix.example.org/".into(),
            store_dir: dir.join("stores/abc"),
            store_passphrase: random_string(32),
            session: StoredAuth::Matrix(MatrixSession {
                meta: SessionMeta {
                    user_id: owned_user_id!("@alice:example.org"),
                    device_id: owned_device_id!("DEVICE"),
                },
                tokens: SessionTokens {
                    access_token: "secret-token".into(),
                    refresh_token: None,
                },
            }),
        }
    }

    /// Every mock server signs in the same user and device, as two sessions
    /// here do. On Windows and macOS a shared keychain entry gave one test the
    /// store passphrase of another.
    #[test]
    fn sessions_of_two_tests_do_not_share_their_secrets() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (first, second) = (sample(one.path()), sample(two.path()));
        let file = |dir: &tempfile::TempDir| dir.path().join("session.json");
        save(&file(&one), &first).unwrap();
        save(&file(&two), &second).unwrap();

        let loaded = load(&file(&one)).unwrap().unwrap();
        assert_eq!(loaded.store_passphrase, first.store_passphrase);
        remove(&file(&two)).unwrap();
        assert!(load(&file(&one)).unwrap().is_some());
        remove(&file(&one)).unwrap();
    }

    pub(super) fn sample_oauth(dir: &Path) -> StoredSession {
        let mut stored = sample(dir);
        stored.session = StoredAuth::OAuth {
            client_id: "01HCLIENT".into(),
            meta: stored.session.meta().clone(),
            tokens: SessionTokens {
                access_token: "oauth-access".into(),
                refresh_token: Some("oauth-refresh".into()),
            },
        };
        stored
    }

    const ACCOUNT: &str = "@alice:example.org/DEVICE";

    struct StorePause {
        entered: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
    }

    /// In-memory fake of the OS keychain.
    #[derive(Default)]
    pub(super) struct MemoryKeychain {
        entries: Mutex<HashMap<String, KeychainSecrets>>,
        pause_next_store: Mutex<Option<StorePause>>,
    }

    impl Keychain for MemoryKeychain {
        fn store(&self, account: &str, secrets: &KeychainSecrets) -> Result<()> {
            let pause = self.pause_next_store.lock().unwrap().take();
            if let Some(StorePause { entered, resume }) = pause {
                entered.send(()).unwrap();
                resume
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
            }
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

    /// Model the file left when logout deleted the keychain entry but
    /// couldn't unlink the session file.
    pub(crate) fn leave_keychain_metadata(path: &Path, stored: &StoredSession) {
        let keychain = MemoryKeychain::default();
        save_with(&keychain, path, stored).unwrap();
        let meta = stored.session.meta();
        let account = keychain_account(meta.user_id.as_str(), meta.device_id.as_str());
        keychain.delete(&account).unwrap();
        assert!(load_with(&keychain, path).is_err());
    }

    /// A keychain that cannot be reached, like a headless machine without a
    /// Secret Service.
    pub(super) struct UnavailableKeychain;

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

    #[test]
    fn the_store_is_found_after_the_data_moved() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let (before, after) = (dir.join("before"), dir.join("after"));
        let keychain = MemoryKeychain::default();
        let stored = sample(&before);
        fs::create_dir_all(&stored.store_dir).unwrap();
        save_with(&keychain, &before.join("session.json"), &stored).unwrap();

        let store_of = |data: &Path| {
            let session = load_with(&keychain, &data.join("session.json")).unwrap();
            session.expect("the session is there").store_dir
        };
        assert_eq!(store_of(&before), before.join("stores/abc"));

        // An update on an iPhone.
        fs::rename(&before, &after).unwrap();
        assert_eq!(store_of(&after), after.join("stores/abc"));

        // A store somewhere else, or one that is gone, stays what the file says.
        fs::remove_dir_all(after.join("stores")).unwrap();
        assert_eq!(store_of(&after), before.join("stores/abc"));
    }

    #[test]
    fn refresh_accepts_the_resolved_store_after_a_move() {
        let dir = tempfile::tempdir().unwrap();
        let after = dir.path();
        let keychain = MemoryKeychain::default();
        let stored = sample(Path::new("old"));
        fs::create_dir_all(after.join("stores/abc")).unwrap();
        save_with(&keychain, &after.join("session.json"), &stored).unwrap();
        let path = after.join("session.json");
        let moved = load_with(&keychain, &path).unwrap().unwrap();
        let tokens = sample_oauth(after).session.tokens().clone();
        save_refreshed_with(&keychain, &path, &moved, tokens.clone()).unwrap();
        let loaded = load_with(&keychain, &path).unwrap().unwrap();
        assert_eq!(loaded.session, moved.session.with_tokens(tokens));
    }

    #[test]
    fn save_and_load_round_trip_through_keychain() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        let keychain = MemoryKeychain::default();
        assert!(load_with(&keychain, &path).unwrap().is_none());

        let stored = sample(dir);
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
    }

    #[test]
    fn falls_back_to_file_when_keychain_is_unavailable() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        let stored = sample(dir);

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
    }

    #[test]
    fn migrates_a_file_that_still_carries_secrets() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        let stored = sample(dir);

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
        fs::write(&path, serde_json::to_vec_pretty(&old).unwrap()).unwrap();

        // Loads as before...
        let keychain = MemoryKeychain::default();
        let loaded = load_with(&keychain, &path)
            .unwrap()
            .expect("old session loads");
        assert_eq!(loaded.session.tokens().access_token, "secret-token");
        assert_eq!(
            loaded.session.tokens().refresh_token.as_deref(),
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
            loaded.session.tokens().refresh_token.as_deref(),
            Some("secret-refresh")
        );
    }

    #[test]
    fn oauth_session_round_trips_through_keychain_and_file() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        let stored = sample_oauth(dir);

        let keychain = MemoryKeychain::default();
        save_with(&keychain, &path, &stored).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"oauth_client_id\": \"01HCLIENT\""));
        assert!(!text.contains("oauth-access") && !text.contains("oauth-refresh"));
        let loaded = load_with(&keychain, &path).unwrap().expect("saved");
        assert_eq!(loaded.session, stored.session);
        let AuthSession::OAuth(oauth) = loaded.session.auth_session() else {
            panic!("an OAuth session restores through the OAuth API");
        };
        assert_eq!(oauth.client_id.as_str(), "01HCLIENT");
        assert_eq!(
            oauth.user.tokens.refresh_token.as_deref(),
            Some("oauth-refresh")
        );
        assert!(matches!(
            sample(dir).session.auth_session(),
            AuthSession::Matrix(_)
        ));

        // Without a keychain the tokens live in the file, client id included.
        save_with(&UnavailableKeychain, &path, &stored).unwrap();
        let loaded = load_with(&UnavailableKeychain, &path)
            .unwrap()
            .expect("saved");
        assert_eq!(loaded.session, stored.session);
    }

    #[test]
    fn refreshed_tokens_keep_the_session_kind_and_client_id() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let refreshed = SessionTokens {
            access_token: "new-access".into(),
            refresh_token: Some("new-refresh".into()),
        };

        let oauth = sample_oauth(dir).session.with_tokens(refreshed.clone());
        assert!(matches!(&oauth, StoredAuth::OAuth { client_id, .. } if client_id == "01HCLIENT"));
        assert_eq!(oauth.tokens().access_token, "new-access");
        assert_eq!(oauth.meta().device_id.as_str(), "DEVICE");

        let matrix = sample(dir).session.with_tokens(refreshed);
        assert!(!matrix.is_oauth());
        assert_eq!(
            matrix.tokens().refresh_token.as_deref(),
            Some("new-refresh")
        );
    }

    /// Session files exactly as written before OAuth support, with the
    /// secrets in the keychain: they must keep restoring as Matrix sessions.
    #[test]
    fn session_files_without_an_oauth_client_id_restore_as_matrix() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        fs::write(
            &path,
            r#"{
              "homeserver": "https://matrix.example.org/",
              "store_dir": "/data/stores/abc",
              "session": { "user_id": "@alice:example.org", "device_id": "DEVICE" },
              "secrets_in_keychain": true
            }"#,
        )
        .unwrap();
        let keychain = MemoryKeychain::default();
        keychain
            .store(
                ACCOUNT,
                &KeychainSecrets {
                    access_token: "secret-token".into(),
                    refresh_token: Some("secret-refresh".into()),
                    store_passphrase: "passphrase".into(),
                },
            )
            .unwrap();

        let loaded = load_with(&keychain, &path).unwrap().expect("loads");
        let AuthSession::Matrix(session) = loaded.session.auth_session() else {
            panic!("an old session is a Matrix session");
        };
        assert_eq!(session.tokens.access_token, "secret-token");
        assert_eq!(
            session.tokens.refresh_token.as_deref(),
            Some("secret-refresh")
        );

        // Saving it again does not add anything an older version would trip on.
        save_with(&keychain, &path, &loaded).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("oauth"));
    }

    #[test]
    fn failed_keychain_refresh_leaves_metadata_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let stored = sample_oauth(dir.path());
        let keychain = MemoryKeychain::default();
        save_with(&keychain, &path, &stored).unwrap();
        let before = fs::read(&path).unwrap();
        let tokens = SessionTokens {
            access_token: "rotated".into(),
            refresh_token: Some("rotated-refresh".into()),
        };
        let result = save_refreshed_with(&UnavailableKeychain, &path, &stored, tokens);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(result.is_err());
    }

    #[test]
    fn file_refresh_stays_readable_without_a_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let stored = sample_oauth(dir.path());
        save_with(&UnavailableKeychain, &path, &stored).unwrap();
        let tokens = SessionTokens {
            access_token: "rotated".into(),
            refresh_token: Some("rotated-refresh".into()),
        };
        let keychain = MemoryKeychain::default();
        save_refreshed_with(&keychain, &path, &stored, tokens.clone()).unwrap();
        assert!(keychain.entries.lock().unwrap().is_empty());
        let loaded = load_with(&UnavailableKeychain, &path).unwrap().unwrap();
        assert_eq!(loaded.session, stored.session.with_tokens(tokens));
        assert_eq!(loaded.store_passphrase, stored.store_passphrase);
    }

    #[test]
    fn refreshed_tokens_are_saved_only_while_the_session_is_current() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        let keychain = MemoryKeychain::default();
        let stored = sample_oauth(dir);
        let tokens = SessionTokens {
            access_token: "new-access".into(),
            refresh_token: Some("new-refresh".into()),
        };

        // Logged out: nothing comes back.
        save_refreshed_with(&keychain, &path, &stored, tokens.clone()).unwrap();
        assert!(!path.exists());
        assert!(keychain.entries.lock().unwrap().is_empty());

        save_with(&keychain, &path, &stored).unwrap();
        save_refreshed_with(&keychain, &path, &stored, tokens.clone()).unwrap();
        let loaded = load_with(&keychain, &path).unwrap().expect("saved");
        assert_eq!(loaded.session, stored.session.with_tokens(tokens.clone()));

        let mut other = sample(dir);
        other.session = StoredAuth::Matrix(MatrixSession {
            meta: SessionMeta {
                user_id: owned_user_id!("@alice:example.org"),
                device_id: owned_device_id!("OTHER"),
            },
            tokens: other.session.tokens().clone(),
        });
        save_with(&keychain, &path, &other).unwrap();
        save_refreshed_with(&keychain, &path, &stored, tokens).unwrap();
        let loaded = load_with(&keychain, &path).unwrap().expect("saved");
        assert_eq!(loaded.session, other.session);
    }

    #[test]
    fn logout_during_refresh_removes_both_file_and_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let keychain = MemoryKeychain::default();
        let stored = sample_oauth(dir.path());
        save_with(&keychain, &path, &stored).unwrap();
        let (entered, paused) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        *keychain.pause_next_store.lock().unwrap() = Some(StorePause {
            entered,
            resume: wait,
        });

        let (done, removed) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let tokens = sample(dir.path()).session.tokens().clone();
                save_refreshed_with(&keychain, &path, &stored, tokens).unwrap();
            });
            // The refresh has read the file but has not written either secret yet.
            paused
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            scope.spawn(|| {
                remove_with(&keychain, &path).unwrap();
                done.send(()).unwrap();
            });
            // Without serialization logout finishes here, before the stale writes.
            let _ = removed.recv_timeout(std::time::Duration::from_millis(100));
            resume.send(()).unwrap();
        });
        assert!(!path.exists());
        assert!(keychain.load(ACCOUNT).unwrap().is_none());
    }

    #[test]
    fn refresh_cannot_overwrite_a_replacement_that_reuses_device_and_user_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let keychain = MemoryKeychain::default();
        let stored = sample_oauth(dir.path());
        let mut new_store = sample_oauth(dir.path());
        new_store.store_dir = dir.path().join("stores/other");
        let mut new_server = sample_oauth(dir.path());
        new_server.homeserver = "https://other.example.org/".into();
        for replacement in [new_store, new_server] {
            save_with(&keychain, &path, &replacement).unwrap();
            let tokens = sample(dir.path()).session.tokens().clone();
            save_refreshed_with(&keychain, &path, &stored, tokens).unwrap();
            let loaded = load_with(&keychain, &path).unwrap().unwrap();
            assert_eq!(loaded.session, replacement.session);
            assert_eq!(loaded.store_passphrase, replacement.store_passphrase);
        }
    }

    #[test]
    fn a_session_is_current_until_the_file_names_another() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        let keychain = MemoryKeychain::default();
        assert!(is_current(&path, None));

        let stored = sample(dir);
        assert!(!is_current(&path, Some(&stored)));
        save_with(&keychain, &path, &stored).unwrap();
        assert!(is_current(&path, Some(&stored)));
        assert!(!is_current(&path, None));

        let mut other = stored.clone();
        other.store_dir = dir.join("stores/other");
        save_with(&keychain, &path, &other).unwrap();
        assert!(!is_current(&path, Some(&stored)));
        assert!(is_current(&path, Some(&other)));

        fs::write(&path, "damaged").unwrap();
        assert!(!is_current(&path, Some(&other)));
    }

    #[test]
    fn load_fails_when_the_keychain_entry_is_gone() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let path = dir.join("session.json");
        let stored = sample(dir);
        let keychain = MemoryKeychain::default();
        save_with(&keychain, &path, &stored).unwrap();
        keychain.entries.lock().unwrap().remove(ACCOUNT);

        let err = load_with(&keychain, &path).unwrap_err();
        assert!(err.to_string().contains("no secrets"));
    }

    #[test]
    fn debug_hides_secrets() {
        let stored = sample(Path::new("/tmp"));
        let text = format!("{stored:?}");
        assert!(!text.contains("secret-token"));
        assert!(!text.contains(&stored.store_passphrase));
    }
}
