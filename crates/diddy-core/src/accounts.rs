//! The registry of accounts ("connections") of one profile, as plain data.
//!
//! Diddy can keep several Matrix accounts and switch between them in one
//! process (issue #58). Each account has its own data directory with its own
//! `session.json`, stores and presence ([`AppPaths::for_account`]); the
//! account that existed before multi-account support is the
//! [`ORIGINAL_ID`] account and keeps living in the profile root, so upgrading
//! moves no files.
//!
//! `accounts.json` in the profile root lists them in order, remembers the
//! active one and, once known, the server and Matrix ID of each. It holds no
//! secrets: tokens and store passphrases stay in the OS keychain, keyed by
//! user and device id ([`crate::session`]). A missing file means the original
//! account only. Loading is forward compatible: unknown keys are preserved, and
//! an entry that names no account is not shown but kept in the file.
//!
//! Everything here is pure or plain file I/O; the `Core` commands that use it
//! are in `service/accounts.rs`.
//!
//! [`AppPaths::for_account`]: crate::paths::AppPaths::for_account

use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use rand::RngExt;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::paths::AppPaths;
use crate::private_file::{self, Stored};

/// Id of the account that lives in the profile root.
pub const ORIGINAL_ID: &str = "main";

/// Format version written to `accounts.json`.
const VERSION: u32 = 1;

const MAX_SERVER_BYTES: usize = 2048;

/// How many accounts sync in the background besides the one on screen
/// (#67). Each runs its own client, sliding sync and runtime; past this many
/// the ones listed last wait until they are opened, as before #67.
pub const MAX_BACKGROUND_ACCOUNTS: usize = 5;

/// Runtime threads of a core started for the background: it only syncs,
/// so it needs no thread per CPU core.
pub const BACKGROUND_WORKERS: usize = 2;

/// Runtime threads of the core of the account on screen, at most (#594): a
/// memory probe measured four workers holding the idle footprint a few MiB
/// below one per CPU core.
pub const FOREGROUND_WORKERS: usize = 4;

/// The number of runtime threads of the foreground core: never more than
/// [`FOREGROUND_WORKERS`], never fewer than one. `available` is how many
/// CPUs the process may use.
pub fn foreground_workers(available: usize) -> usize {
    available.clamp(1, FOREGROUND_WORKERS)
}

/// Serialises read-modify-write cycles of the registry within the process.
static REGISTRY_LOCK: Mutex<()> = Mutex::new(());

/// One saved account, as listed by [`Core::connection_profiles`].
///
/// [`Core::connection_profiles`]: crate::Core::connection_profiles
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionProfile {
    pub id: String,
    /// What the list shows: the Matrix ID once signed in, otherwise the
    /// server, or "Original login" for the original account.
    pub name: String,
    /// The homeserver as shown to the user (`matrix.org`); empty while unknown.
    pub server: String,
    /// The Matrix ID last signed in there, once known.
    pub user_id: Option<String>,
    /// Whether a session is stored, so opening it needs no sign-in.
    pub signed_in: bool,
    /// The account in the profile root; it cannot be deleted.
    pub original: bool,
    /// The account this `Core` belongs to, the one on screen.
    pub current: bool,
}

/// One account in `accounts.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountEntry {
    pub id: String,
    /// Homeserver URL: the one entered when adding the account, replaced by
    /// the one signed in to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The Matrix ID last signed in. Kept after signing out, to name the
    /// entry; [`ConnectionProfile::signed_in`] says whether a session is kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

impl AccountEntry {
    fn new(id: impl Into<String>, server: Option<String>) -> Self {
        Self {
            id: id.into(),
            server,
            user_id: None,
            extra: Default::default(),
        }
    }

    /// The entry as it stands in the file, or `None` if it names no account.
    /// The id alone finds the account's directory with its session, so a
    /// server or Matrix ID that is not text only leaves the row without it.
    fn read(value: &serde_json::Value) -> Option<Self> {
        let text = |key| value.get(key).and_then(|value| value.as_str());
        let id = text("id").filter(|id| is_valid_id(id))?;
        Some(Self {
            id: id.to_owned(),
            server: text("server").map(str::to_owned),
            user_id: text("user_id").map(str::to_owned),
            extra: value
                .as_object()?
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "id" | "server" | "user_id"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        })
    }

    pub fn is_original(&self) -> bool {
        self.id == ORIGINAL_ID
    }

    /// The row of the connections list.
    pub fn profile(&self, current_id: &str, signed_in: bool) -> ConnectionProfile {
        let server = self
            .server
            .as_deref()
            .map(display_server)
            .unwrap_or_default();
        let name = match (&self.user_id, self.is_original()) {
            (Some(user_id), _) => user_id.clone(),
            (None, true) => diddy_i18n::t!("Original login").to_owned(),
            (None, false) if !server.is_empty() => server.clone(),
            (None, false) => diddy_i18n::t!("New login").to_owned(),
        };
        ConnectionProfile {
            id: self.id.clone(),
            name,
            server,
            user_id: self.user_id.clone(),
            signed_in,
            original: self.is_original(),
            current: self.id == current_id,
        }
    }
}

/// The accounts in order (the original one first) and the active one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    accounts: Vec<AccountEntry>,
    active: String,
    /// What the file lists but this version cannot read. Written back as it
    /// was: a save must not be what loses it.
    unread: Vec<serde_json::Value>,
    version: u32,
    extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Registry {
    /// What a profile without `accounts.json` has: the original account.
    fn default() -> Self {
        Self {
            accounts: vec![AccountEntry::new(ORIGINAL_ID, None)],
            active: ORIGINAL_ID.to_owned(),
            unread: Vec::new(),
            version: VERSION,
            extra: Default::default(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RegistryFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    active: Option<String>,
    /// Kept as raw values so one broken entry does not lose the others.
    #[serde(default)]
    accounts: Vec<serde_json::Value>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

impl Registry {
    /// Reads `accounts.json` text. Never fails on content written by another
    /// version: entries that name no account are set aside, duplicate ones
    /// dropped, the original account is always there and first, an unknown
    /// active account falls back to the original one.
    pub fn decode(text: &str) -> Result<Self> {
        let file: RegistryFile =
            serde_json::from_str(text).context("accounts.json is not valid JSON")?;
        let mut accounts: Vec<AccountEntry> = Vec::new();
        let mut unread = Vec::new();
        for value in file.accounts {
            let Some(entry) = AccountEntry::read(&value) else {
                warn!("an entry of accounts.json names no account; it is kept, but not shown");
                unread.push(value);
                continue;
            };
            if !accounts.iter().any(|known| known.id == entry.id) {
                accounts.push(entry);
            }
        }
        match accounts.iter().position(AccountEntry::is_original) {
            Some(0) => {}
            Some(index) => {
                let original = accounts.remove(index);
                accounts.insert(0, original);
            }
            None => accounts.insert(0, AccountEntry::new(ORIGINAL_ID, None)),
        }
        let active = file
            .active
            .filter(|id| accounts.iter().any(|entry| &entry.id == id))
            .unwrap_or_else(|| ORIGINAL_ID.to_owned());
        Ok(Self {
            accounts,
            active,
            unread,
            version: file.version.max(VERSION),
            extra: file.extra,
        })
    }

    pub fn encode(&self) -> Result<String> {
        let file = RegistryFile {
            version: self.version,
            extra: self.extra.clone(),
            active: Some(self.active.clone()),
            accounts: self
                .accounts
                .iter()
                .map(serde_json::to_value)
                .chain(self.unread.iter().cloned().map(Ok))
                .collect::<Result<_, _>>()?,
        };
        Ok(serde_json::to_string_pretty(&file)?)
    }

    pub fn accounts(&self) -> &[AccountEntry] {
        &self.accounts
    }

    pub fn get(&self, id: &str) -> Option<&AccountEntry> {
        self.accounts.iter().find(|entry| entry.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut AccountEntry> {
        self.accounts.iter_mut().find(|entry| entry.id == id)
    }

    /// The account to open on start.
    pub fn active(&self) -> &str {
        &self.active
    }

    /// The rows of the connections list, in order. `signed_in` tells
    /// whether an account has a stored session.
    pub fn profiles(
        &self,
        current_id: &str,
        signed_in: impl Fn(&str) -> bool,
    ) -> Vec<ConnectionProfile> {
        self.accounts
            .iter()
            .map(|entry| entry.profile(current_id, signed_in(&entry.id)))
            .collect()
    }

    /// Appends a new account for `server` (already normalised, see
    /// [`normalize_server`]) under the fresh id `id`.
    pub fn add(&mut self, id: String, server: String) -> Result<&AccountEntry> {
        if !is_valid_id(&id) || id == ORIGINAL_ID {
            bail!(diddy_i18n::t!("Invalid connection id."));
        }
        if self.get(&id).is_some() {
            bail!(diddy_i18n::t!("This connection already exists."));
        }
        self.accounts.push(AccountEntry::new(id, Some(server)));
        Ok(self.accounts.last().expect("just pushed"))
    }

    /// Removes the account `id`. The original account lives in the profile
    /// root and the active one is in use, so neither can be removed.
    pub fn remove(&mut self, id: &str) -> Result<AccountEntry> {
        if id == ORIGINAL_ID {
            bail!(diddy_i18n::t!("The original login cannot be removed."));
        }
        if id == self.active {
            bail!(diddy_i18n::t!(
                "This account is open. Switch to another one before deleting it."
            ));
        }
        let index = self
            .accounts
            .iter()
            .position(|entry| entry.id == id)
            .context(diddy_i18n::t!("This connection does not exist (any more)."))?;
        Ok(self.accounts.remove(index))
    }

    pub fn set_active(&mut self, id: &str) -> Result<()> {
        if self.get(id).is_none() {
            bail!(diddy_i18n::t!("This connection does not exist (any more)."));
        }
        self.active = id.to_owned();
        Ok(())
    }

    /// Notes who signed in to account `id` and where. Returns whether
    /// anything changed.
    pub fn record_login(&mut self, id: &str, user_id: &str, server: &str) -> bool {
        let Some(entry) = self.get_mut(id) else {
            return false;
        };
        let server = server.trim_end_matches('/');
        let changed =
            entry.user_id.as_deref() != Some(user_id) || entry.server.as_deref() != Some(server);
        entry.user_id = Some(user_id.to_owned());
        entry.server = Some(server.to_owned());
        changed
    }
}

/// The accounts to sync in the background on start (#67): the signed-in
/// ones other than the account on screen, in list order, at most
/// [`MAX_BACKGROUND_ACCOUNTS`].
pub fn background_ids(profiles: &[ConnectionProfile]) -> Vec<String> {
    profiles
        .iter()
        .filter(|profile| profile.signed_in && !profile.current)
        .take(MAX_BACKGROUND_ACCOUNTS)
        .map(|profile| profile.id.clone())
        .collect()
}

/// Whether the account left on switching goes on syncing in the
/// background, given how many others will be running there besides it.
pub fn keep_in_background(others_running: usize) -> bool {
    others_running < MAX_BACKGROUND_ACCOUNTS
}

/// Whether leaving account `entry` should drop it from the list: an added
/// account that was never signed in to (no session file) is an abandoned
/// "Open a separate login" and would only clutter the list.
pub fn is_abandoned(entry: &AccountEntry, has_session: bool) -> bool {
    !entry.is_original() && entry.user_id.is_none() && !has_session
}

/// [`ORIGINAL_ID`] or 32 lowercase hex digits ([`new_id`]). Ids name
/// directories, so nothing else is accepted.
pub fn is_valid_id(id: &str) -> bool {
    id == ORIGINAL_ID
        || (id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// A fresh random account id.
pub fn new_id() -> String {
    let bytes: [u8; 16] = rand::rng().random();
    hex::encode(bytes)
}

pub fn normalize_server(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SERVER_BYTES {
        bail!(diddy_i18n::t!("Please enter a homeserver address."));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let url =
        Url::parse(&with_scheme).context(diddy_i18n::t!("The homeserver address is not valid."))?;
    let loopback = url.host_str().is_some_and(is_loopback);
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => bail!(diddy_i18n::t!(
            "Please use HTTPS; HTTP is only allowed for local test servers."
        )),
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none_or(str::is_empty)
    {
        bail!(diddy_i18n::t!(
            "Enter only the server address, without password, query or fragment."
        ));
    }
    let normalized = url.as_str().trim_end_matches('/').to_owned();
    if normalized.len() > MAX_SERVER_BYTES {
        bail!(diddy_i18n::t!("The homeserver address is too long."));
    }
    Ok(normalized)
}

/// `localhost`, `127.x.x.x` or `[::1]`, as the URL parser writes hosts.
fn is_loopback(host: &str) -> bool {
    if let Some(ip) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return ip.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback());
    }
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// The server as people write it: `matrix.org` for `https://matrix.org`,
/// the whole URL when it has a port, a path or plain HTTP. Also what the
/// sign-in form of a new account is pre-filled with, so that the usual
/// server-name discovery (`.well-known`) applies.
pub fn display_server(server: &str) -> String {
    match Url::parse(server) {
        Ok(url)
            if url.scheme() == "https"
                && url.port().is_none()
                && matches!(url.path(), "" | "/") =>
        {
            url.host_str().unwrap_or(server).to_owned()
        }
        _ => server.trim_end_matches('/').to_owned(),
    }
}

/// Reads the registry; a missing file is the original account alone. One
/// that cannot be used is shown the same way, but it is not written over
/// without a copy (see [`update`]).
pub fn load(path: &Path) -> Registry {
    read(path).0
}

/// The registry, and whether the file may be replaced.
fn read(path: &Path) -> (Registry, bool) {
    let decode = |bytes: &[u8]| {
        let text = std::str::from_utf8(bytes).context("the account list is not text")?;
        Registry::decode(text)
    };
    match private_file::read_stored(path, decode) {
        Stored::Found(registry) => (registry, true),
        Stored::Missing | Stored::Damaged(_) => (Registry::default(), true),
        Stored::Blocked => (Registry::default(), false),
    }
}

/// Writes the registry atomically (temporary file, then rename).
pub fn save(path: &Path, registry: &Registry) -> Result<()> {
    private_file::write(path, registry.encode()?)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

/// Loads the registry, lets `change` edit it and saves it if `change`
/// returns `Ok` and changed something. Serialised within the process.
pub fn update<T>(path: &Path, change: impl FnOnce(&mut Registry) -> Result<T>) -> Result<T> {
    let _guard = REGISTRY_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let (mut registry, replaceable) = read(path);
    let before = registry.clone();
    let result = change(&mut registry)?;
    if registry != before || !path.exists() {
        if !replaceable {
            bail!(diddy_i18n::t!(
                "The list of connections cannot be read, so it was not changed."
            ));
        }
        save(path, &registry)?;
    }
    Ok(result)
}

/// The paths of the account to open on start: the active one of the
/// registry under `root`, or the original account if its directory is gone
/// (which then becomes the active one). Blocks on file I/O.
pub fn startup_paths(root: &AppPaths) -> AppPaths {
    let registry = load(&root.accounts_file());
    let paths = root.for_account(registry.active());
    // The original account's directory is the root, created on demand.
    if registry.active() == ORIGINAL_ID || paths.data_dir().is_dir() {
        return paths;
    }
    warn!(
        account = registry.active(),
        "the active account's directory is missing; opening the original account"
    );
    if let Err(err) = update(&root.accounts_file(), |registry| {
        registry.set_active(ORIGINAL_ID)
    }) {
        warn!("failed to update the account registry: {err:#}");
    }
    root.for_account(ORIGINAL_ID)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    fn profile(id: &str, signed_in: bool, current: bool) -> ConnectionProfile {
        ConnectionProfile {
            id: id.to_owned(),
            name: id.to_owned(),
            server: String::new(),
            user_id: None,
            signed_in,
            original: id == ORIGINAL_ID,
            current,
        }
    }

    #[test]
    fn signed_in_accounts_not_on_screen_sync_in_the_background() {
        let profiles = [
            profile(ORIGINAL_ID, true, false),
            profile(A, false, false),
            profile(B, true, true),
        ];
        assert_eq!(background_ids(&profiles), [ORIGINAL_ID]);
        assert!(background_ids(&[profile(ORIGINAL_ID, true, true)]).is_empty());
    }

    #[test]
    fn background_accounts_are_capped_in_list_order() {
        let ids: Vec<String> = (0..MAX_BACKGROUND_ACCOUNTS + 2)
            .map(|n| format!("{n:032x}"))
            .collect();
        let profiles: Vec<_> = ids.iter().map(|id| profile(id, true, false)).collect();
        assert_eq!(
            background_ids(&profiles),
            ids[..MAX_BACKGROUND_ACCOUNTS].to_vec()
        );
        assert!(keep_in_background(0));
        assert!(keep_in_background(MAX_BACKGROUND_ACCOUNTS - 1));
        assert!(!keep_in_background(MAX_BACKGROUND_ACCOUNTS));
    }

    #[test]
    fn the_foreground_core_gets_at_most_four_threads() {
        assert_eq!(foreground_workers(1), 1);
        assert_eq!(foreground_workers(3), 3);
        assert_eq!(foreground_workers(4), 4);
        assert_eq!(foreground_workers(24), FOREGROUND_WORKERS);
        // A machine reporting nothing still runs one thread.
        assert_eq!(foreground_workers(0), 1);
    }

    fn registry_with(ids: &[&str]) -> Registry {
        let mut registry = Registry::default();
        for id in ids {
            registry
                .add((*id).to_owned(), "https://example.org".into())
                .unwrap();
        }
        registry
    }

    fn ids(registry: &Registry) -> Vec<&str> {
        registry.accounts().iter().map(|e| e.id.as_str()).collect()
    }

    #[test]
    fn a_profile_without_registry_has_the_original_account() {
        let registry = Registry::default();
        assert_eq!(ids(&registry), [ORIGINAL_ID]);
        assert_eq!(registry.active(), ORIGINAL_ID);
    }

    #[test]
    fn round_trips_through_json() {
        let mut registry = registry_with(&[A, B]);
        registry.set_active(B).unwrap();
        registry.record_login(A, "@alice:example.org", "https://matrix.example.org/");
        let decoded = Registry::decode(&registry.encode().unwrap()).unwrap();
        assert_eq!(decoded, registry);
        assert_eq!(
            decoded.get(A).unwrap().server.as_deref(),
            Some("https://matrix.example.org")
        );
    }

    #[test]
    fn decoding_is_forward_compatible() {
        let text = format!(
            r#"{{
                "version": 9,
                "future": true,
                "active": "{B}",
                "accounts": [
                    {{ "id": "{A}", "server": "https://a.org", "colour": "red" }},
                    {{ "id": "../../etc" }},
                    {{ "server": "no id" }},
                    {{ "id": "{A}", "server": "https://duplicate.org" }},
                    {{ "id": "main", "user_id": "@me:x.org" }},
                    {{ "id": "{B}" }}
                ]
            }}"#
        );
        let registry = Registry::decode(&text).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&registry.encode().unwrap()).unwrap();
        assert_eq!(saved["version"], 9);
        assert_eq!(saved["future"], true);
        assert_eq!(saved["accounts"][1]["colour"], "red");
        // The original comes first, the unreadable and duplicate entries are
        // not listed.
        assert_eq!(ids(&registry), [ORIGINAL_ID, A, B]);
        assert_eq!(
            registry.get(A).unwrap().server.as_deref(),
            Some("https://a.org")
        );
        assert_eq!(
            registry.get(ORIGINAL_ID).unwrap().user_id.as_deref(),
            Some("@me:x.org")
        );
        assert_eq!(registry.active(), B);
    }

    #[test]
    fn an_account_with_unreadable_details_stays_in_the_list() {
        let text = format!(
            r#"{{
                "active": "{B}",
                "accounts": [
                    {{ "id": "{A}", "server": 5, "user_id": "@a:a.org" }},
                    {{ "id": "{B}", "server": "https://b.org", "user_id": ["@b:b.org"] }}
                ]
            }}"#
        );
        let registry = Registry::decode(&text).unwrap();
        assert_eq!(ids(&registry), [ORIGINAL_ID, A, B]);
        assert_eq!(registry.active(), B);
        let a = registry.get(A).unwrap();
        assert_eq!(a.server, None);
        assert_eq!(a.user_id.as_deref(), Some("@a:a.org"));
        let b = registry.get(B).unwrap();
        assert_eq!(b.server.as_deref(), Some("https://b.org"));
        assert_eq!(b.user_id, None);
    }

    #[test]
    fn saving_keeps_the_entries_that_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let newer = serde_json::json!({ "id": "a-newer-kind-of-id", "server": "https://a.org" });
        let nameless = serde_json::json!({ "server": "https://b.org" });
        let file = serde_json::json!({ "accounts": [newer, { "id": A }, nameless] });
        fs::write(&path, file.to_string()).unwrap();

        update(&path, |registry| {
            assert_eq!(ids(registry), [ORIGINAL_ID, A]);
            registry.add(B.to_owned(), "https://b.org".into()).map(drop)
        })
        .unwrap();
        update(&path, |registry| registry.set_active(A)).unwrap();

        assert_eq!(ids(&load(&path)), [ORIGINAL_ID, A, B]);
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let accounts = saved["accounts"].as_array().unwrap();
        assert_eq!(accounts.len(), 5);
        assert_eq!(accounts[3..], [newer, nameless]);
    }

    #[test]
    fn decoding_repairs_a_missing_original_and_unknown_active() {
        let text = format!(r#"{{ "active": "{B}", "accounts": [ {{ "id": "{A}" }} ] }}"#);
        let registry = Registry::decode(&text).unwrap();
        assert_eq!(ids(&registry), [ORIGINAL_ID, A]);
        assert_eq!(registry.active(), ORIGINAL_ID);
        assert!(Registry::decode("not json").is_err());
        assert_eq!(Registry::decode("{}").unwrap(), Registry::default());
    }

    #[test]
    fn adds_in_order_and_refuses_bad_ids() {
        let mut registry = registry_with(&[A]);
        registry.add(B.to_owned(), "https://b.org".into()).unwrap();
        assert_eq!(ids(&registry), [ORIGINAL_ID, A, B]);
        assert!(registry.add(B.to_owned(), "https://b.org".into()).is_err());
        assert!(registry.add(ORIGINAL_ID.to_owned(), "x".into()).is_err());
        assert!(registry.add("..".to_owned(), "x".into()).is_err());
    }

    #[test]
    fn removes_neither_the_original_nor_the_active_account() {
        let mut registry = registry_with(&[A, B]);
        registry.set_active(A).unwrap();
        assert!(registry.remove(ORIGINAL_ID).is_err());
        assert!(registry.remove(A).is_err());
        assert_eq!(registry.remove(B).unwrap().id, B);
        assert!(registry.remove(B).is_err());
        assert_eq!(ids(&registry), [ORIGINAL_ID, A]);
        assert!(registry.set_active(B).is_err());
    }

    #[test]
    fn records_logins() {
        let mut registry = registry_with(&[A]);
        assert!(registry.record_login(A, "@a:b.org", "https://b.org"));
        assert!(!registry.record_login(A, "@a:b.org", "https://b.org/"));
        let entry = registry.get(A).unwrap();
        assert_eq!(entry.user_id.as_deref(), Some("@a:b.org"));
        assert_eq!(entry.server.as_deref(), Some("https://b.org"));
        assert!(!registry.record_login(B, "@x:y", "https://y"));
    }

    #[test]
    fn profiles_name_the_account() {
        let mut registry = registry_with(&[A, B]);
        registry.record_login(B, "@bob:b.org", "https://b.org");
        let profiles = registry.profiles(B, |id| id == B);
        assert_eq!(profiles[0].name, "Original login");
        assert!(profiles[0].original && !profiles[0].current);
        assert_eq!(profiles[0].server, "");
        assert_eq!(profiles[1].name, "example.org");
        assert_eq!(profiles[1].server, "example.org");
        assert_eq!(profiles[2].name, "@bob:b.org");
        assert_eq!(profiles[2].user_id.as_deref(), Some("@bob:b.org"));
        assert!(profiles[2].current && !profiles[2].original);
        assert!(profiles[2].signed_in && !profiles[1].signed_in);
    }

    #[test]
    fn abandoned_accounts() {
        let mut entry = AccountEntry::new(A, Some("https://a.org".into()));
        assert!(is_abandoned(&entry, false));
        assert!(!is_abandoned(&entry, true));
        entry.user_id = Some("@a:a.org".into());
        assert!(!is_abandoned(&entry, false));
        assert!(!is_abandoned(&AccountEntry::new(ORIGINAL_ID, None), false));
    }

    #[test]
    fn account_ids() {
        assert!(is_valid_id(ORIGINAL_ID));
        assert!(is_valid_id(A));
        assert!(!is_valid_id(&A.to_uppercase()));
        assert!(!is_valid_id(&A[1..]));
        assert!(!is_valid_id("../0123456789abcdef0123456789abc"));
        let id = new_id();
        assert!(is_valid_id(&id), "{id}");
        assert_ne!(new_id(), id);
    }

    #[test]
    fn server_addresses() {
        let ok = |input: &str| normalize_server(input).unwrap();
        assert_eq!(ok(" matrix.org "), "https://matrix.org");
        assert_eq!(ok("https://matrix.org/"), "https://matrix.org");
        assert_eq!(ok("https://Example.org:8448"), "https://example.org:8448");
        assert_eq!(ok("http://127.0.0.1:8008"), "http://127.0.0.1:8008");
        assert_eq!(ok("http://localhost:8008"), "http://localhost:8008");
        assert_eq!(ok("http://[::1]:8008"), "http://[::1]:8008");
        for bad in [
            "",
            "   ",
            "http://matrix.org",
            "ftp://matrix.org",
            "https://user:pw@matrix.org",
            "https://matrix.org/?a=b",
            "https://matrix.org/#x",
            "https://",
            "not a url",
        ] {
            assert!(normalize_server(bad).is_err(), "{bad:?} was accepted");
        }
        assert!(normalize_server(&"a".repeat(MAX_SERVER_BYTES + 1)).is_err());
    }

    #[test]
    fn displayed_servers() {
        assert_eq!(display_server("https://matrix.org"), "matrix.org");
        assert_eq!(
            display_server("https://example.org:8448"),
            "https://example.org:8448"
        );
        assert_eq!(
            display_server("http://127.0.0.1:8008/"),
            "http://127.0.0.1:8008"
        );
        assert_eq!(
            display_server("https://example.org/matrix"),
            "https://example.org/matrix"
        );
    }

    #[test]
    fn file_round_trip_and_startup() {
        let dir = tempfile::tempdir().unwrap();
        // A fresh install: not even the root exists yet.
        let root = AppPaths::in_dir(dir.path().join("profile"));
        // No file yet: the original account, and nothing is created.
        assert_eq!(load(&root.accounts_file()), Registry::default());
        assert_eq!(startup_paths(&root).account_id(), ORIGINAL_ID);
        assert!(!root.root_dir().exists());

        update(&root.accounts_file(), |registry| {
            registry.add(A.to_owned(), "https://a.org".into())?;
            registry.set_active(A)
        })
        .unwrap();
        fs::create_dir_all(root.for_account(A).data_dir()).unwrap();
        assert_eq!(startup_paths(&root).account_id(), A);
        // Its directory vanished: fall back to the original, for good.
        fs::remove_dir(root.for_account(A).data_dir()).unwrap();
        assert_eq!(startup_paths(&root).account_id(), ORIGINAL_ID);
        assert_eq!(load(&root.accounts_file()).active(), ORIGINAL_ID);
        update(&root.accounts_file(), |registry| registry.set_active(A)).unwrap();

        // A failing change saves nothing.
        assert!(update(&root.accounts_file(), |registry| registry.remove(A)).is_err());
        assert_eq!(load(&root.accounts_file()).active(), A);

        fs::write(root.accounts_file(), "garbage").unwrap();
        assert_eq!(load(&root.accounts_file()), Registry::default());
    }

    #[test]
    fn a_registry_that_cannot_be_used_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let add = |path: &Path| {
            update(path, |registry| {
                registry.add(A.to_owned(), "https://a.org".into()).map(drop)
            })
        };

        // Damaged: a copy stays behind, then the file may be replaced.
        fs::write(&path, "garbage").unwrap();
        add(&path).unwrap();
        assert!(load(&path).get(A).is_some());
        assert_eq!(
            fs::read_to_string(dir.path().join("accounts.json.unreadable")).unwrap(),
            "garbage"
        );

        // There but not to be read: the change is refused and says so.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert_eq!(
            add(&path).unwrap_err().to_string(),
            "The list of connections cannot be read, so it was not changed."
        );
    }
}
