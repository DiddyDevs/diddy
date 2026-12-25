#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! The keychain of the session, with the OS store installed by the app.
//!
//! The [`Keychain`] trait exists so tests can run against an in-memory fake
//! instead of the real store, which is not available on headless machines.

use std::sync::OnceLock;

use anyhow::Result;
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

static INSTALLED: OnceLock<&'static dyn Keychain> = OnceLock::new();

/// Installs the store a platform has; the first one wins. Returns whether it was installed.
pub fn install_keychain(keychain: &'static dyn Keychain) -> bool {
    INSTALLED.set(keychain).is_ok()
}

/// Without a store, the session keeps its secrets in its own file, as before.
struct Unavailable;

impl Keychain for Unavailable {
    fn store(&self, _: &str, _: &KeychainSecrets) -> Result<()> {
        anyhow::bail!("no keychain installed")
    }

    fn load(&self, _: &str) -> Result<Option<KeychainSecrets>> {
        Ok(None)
    }

    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

static UNAVAILABLE: Unavailable = Unavailable;

/// Where the app keeps the secrets of its session.
#[cfg(test)]
pub fn app_keychain() -> &'static dyn Keychain {
    // Tests get no real credential store, so their secrets stay in the session
    // file of their own directory. The real one belongs to the whole machine,
    // and every mock server signs in the same user and device: tests running
    // side by side would overwrite each other's store passphrase.
    &UNAVAILABLE
}

/// Where the app keeps the secrets of its session.
#[cfg(not(test))]
pub fn app_keychain() -> &'static dyn Keychain {
    INSTALLED.get().copied().unwrap_or(&UNAVAILABLE)
}
