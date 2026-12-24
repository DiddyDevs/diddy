#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! OS keychain access for the secrets of a logged-in session.
//!
//! The `keyring` crate picks the native credential store per platform:
//! Keychain Services on macOS, the Credential Manager on Windows and the
//! Secret Service on Linux (through zbus, which is pure Rust and needs no
//! libdbus-1). All calls block; [`crate::session`] only makes them where the
//! code already blocks on file I/O.
//!
//! The [`Keychain`] trait exists so tests can run against an in-memory fake
//! instead of the real store, which is not available on headless machines.

use anyhow::{Context, Result};
#[cfg(target_os = "ios")]
use keyring_core as keyring;
use serde::{Deserialize, Serialize};

/// Service name of Diddy's entries in the credential store.
pub const SERVICE: &str = "app.diddy.Diddy";

/// The secrets that must not end up in the plain session file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeychainSecrets {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub store_passphrase: String,
}

/// A credential store keyed by account, abstracted over the OS keychain.
pub trait Keychain: Send + Sync {
    /// Stores `secrets` under `account`, replacing any previous entry.
    fn store(&self, account: &str, secrets: &KeychainSecrets) -> Result<()>;

    /// The secrets stored under `account`, or `None` if there is no entry.
    fn load(&self, account: &str) -> Result<Option<KeychainSecrets>>;

    /// Removes the entry under `account`; a missing entry is not an error.
    fn delete(&self, account: &str) -> Result<()>;
}

/// The platform's native credential store.
pub struct OsKeychain;

#[cfg(not(target_family = "wasm"))]
impl Keychain for OsKeychain {
    fn store(&self, account: &str, secrets: &KeychainSecrets) -> Result<()> {
        let entry = entry(account)?;
        let blob =
            serde_json::to_string(secrets).context("failed to encode the keychain secrets")?;
        entry
            .set_password(&blob)
            .with_context(|| format!("failed to store the secrets for {account}"))?;
        Ok(())
    }

    fn load(&self, account: &str) -> Result<Option<KeychainSecrets>> {
        let entry = entry(account)?;
        match entry.get_password() {
            Ok(blob) => {
                let secrets = serde_json::from_str(&blob)
                    .with_context(|| format!("the keychain entry for {account} is not valid"))?;
                Ok(Some(secrets))
            }
            // No entry means the secrets were never stored or were deleted.
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => {
                Err(err).with_context(|| format!("failed to read the secrets for {account}"))
            }
        }
    }

    fn delete(&self, account: &str) -> Result<()> {
        let entry = entry(account)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => {
                Err(err).with_context(|| format!("failed to delete the secrets for {account}"))
            }
        }
    }
}

#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
fn entry(account: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, account).context("the OS keychain is not available")
}

/// Readable once the phone was unlocked after its start: tokens are refreshed during a call with
/// the screen locked too. Never in a backup for another phone, where it would be the same device.
#[cfg(target_os = "ios")]
fn entry(account: &str) -> Result<keyring::Entry> {
    use apple_native_keyring_store::protected::Store;
    static STORE: std::sync::Once = std::sync::Once::new();
    STORE.call_once(|| match Store::new() {
        Ok(store) => keyring::set_default_store(store),
        Err(err) => tracing::error!("no keychain: {err}"),
    });
    let access = [("access-policy", "after-first-unlock-this-device-only")].into();
    keyring::Entry::new_with_modifiers(SERVICE, account, &access)
        .context("the keychain is not available")
}

/// Where the app keeps the secrets of its session.
#[cfg(not(test))]
pub fn app_keychain() -> impl Keychain {
    OsKeychain
}

/// Tests get no credential store, so their secrets stay in the session file of
/// their own directory. The real one belongs to the whole machine, and every
/// mock server signs in the same user and device: tests running side by side
/// would overwrite each other's store passphrase.
#[cfg(test)]
pub fn app_keychain() -> impl Keychain {
    NoKeychain
}

#[cfg(test)]
struct NoKeychain;

#[cfg(test)]
impl Keychain for NoKeychain {
    fn store(&self, _: &str, _: &KeychainSecrets) -> Result<()> {
        anyhow::bail!("tests have no keychain")
    }

    fn load(&self, _: &str) -> Result<Option<KeychainSecrets>> {
        Ok(None)
    }

    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoke test for the real backend. Availability differs per machine (a
    /// headless box has no Secret Service), so this only asserts that the
    /// calls *return* instead of hanging and, where the store is reachable,
    /// that entries round-trip.
    #[test]
    fn real_keychain_round_trips_when_available() {
        let keychain = OsKeychain;
        let account = "test-account";
        let secrets = KeychainSecrets {
            access_token: "token".into(),
            refresh_token: Some("refresh".into()),
            store_passphrase: "passphrase".into(),
        };
        if let Err(err) = keychain.store(account, &secrets) {
            tracing::warn!("keychain unavailable in this environment: {err:#}");
            return;
        }
        assert_eq!(keychain.load(account).unwrap(), Some(secrets));
        keychain.delete(account).unwrap();
        assert_eq!(keychain.load(account).unwrap(), None);
    }
}

// Use the existing single-record fallback. Web storage has no separate keychain.
#[cfg(target_family = "wasm")]
impl Keychain for OsKeychain {
    fn store(&self, _: &str, _: &KeychainSecrets) -> Result<()> {
        anyhow::bail!("no OS keychain")
    }
    fn load(&self, _: &str) -> Result<Option<KeychainSecrets>> {
        Ok(None)
    }
    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}
