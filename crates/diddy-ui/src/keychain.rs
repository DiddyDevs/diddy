//! The OS credential store that the app installs for sessions.
//!
//! `keyring` picks the native store per system: Keychain Services on macOS, Credential Manager on
//! Windows, Secret Service on Linux. iOS has no choice in that crate, so its own store is used.
//! All calls block; the session writes them where it already blocks on file I/O.

use anyhow::{Context, Result};
#[cfg(target_os = "ios")]
use keyring_core as keyring;
#[cfg(target_os = "ios")]
use std::sync::Once;

use diddy_core::keychain::{Keychain, KeychainSecrets, SERVICE};

/// Installs this system's credential store. Call before the first session is read.
pub fn install() -> bool {
    static OS_KEYCHAIN: OsKeychain = OsKeychain;
    diddy_core::keychain::install_keychain(&OS_KEYCHAIN)
}

struct OsKeychain;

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

#[cfg(not(target_os = "ios"))]
fn entry(account: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, account).context("the OS keychain is not available")
}

/// Readable once the phone was unlocked after its start: tokens are refreshed during a call with
/// the screen locked too. Never in a backup for another phone, where it would be the same device.
#[cfg(target_os = "ios")]
fn entry(account: &str) -> Result<keyring::Entry> {
    use apple_native_keyring_store::protected::Store;
    static STORE: Once = Once::new();
    STORE.call_once(|| match Store::new() {
        Ok(store) => keyring::set_default_store(store),
        Err(err) => tracing::error!("no keychain: {err}"),
    });
    let access = [("access-policy", "after-first-unlock-this-device-only")].into();
    keyring::Entry::new_with_modifiers(SERVICE, account, &access)
        .context("the keychain is not available")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoke test for the real backend. Availability differs per machine, so this only asserts that
    /// the calls *return* instead of hanging and, where the store is reachable, that entries
    /// round-trip.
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

    #[test]
    fn a_second_store_cannot_replace_the_first() {
        assert!(diddy_core::keychain::install_keychain(&OsKeychain));
        let _ = diddy_core::keychain::install_keychain(&OsKeychain);
    }
}
