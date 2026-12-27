//! Makes the stores of an account quick to open.
//!
//! Each of the four databases holds the key of its data, encrypted with the
//! passphrase of the store. The SDK stretches a passphrase with 200,000 rounds of
//! hashing, as a person may have chosen it, and does so for each database at every
//! start. Ours is 32 random characters (see [`crate::session::random_string`]),
//! which nobody finds by trying, however quick a try is: the rounds only cost time.
//!
//! The number of rounds is stored beside the key. So the key is encrypted once more
//! with the same passphrase and few rounds, some time after the start, and every
//! version of Diddy, older ones too, opens the store as before.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use matrix_sdk::{
    EVENT_CACHE_STORE_DATABASE_NAME, MEDIA_STORE_DATABASE_NAME, STATE_STORE_DATABASE_NAME,
};
use matrix_sdk_store_encryption::StoreCipher;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _};
use serde::Deserialize;
use tokio::sync::Mutex;
use tracing::{info, warn};

/// The databases in the directory of a store. The SDK does not export the name of
/// the crypto store's.
const DATABASES: [&str; 4] = [
    STATE_STORE_DATABASE_NAME,
    "matrix-sdk-crypto.sqlite3",
    EVENT_CACHE_STORE_DATABASE_NAME,
    MEDIA_STORE_DATABASE_NAME,
];
/// Where the SDK keeps the encrypted key: the row with this key in the table `kv`.
const ROW: &str = "cipher";
/// The rounds of [`StoreCipher::_insecure_export_fast_for_testing`].
const FEW_ROUNDS: u32 = 1_000;
/// Long after the rooms are shown and the first sync is through.
const AFTER_START: Duration = Duration::from_secs(20);
/// As long as the SDK waits for another writer.
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// Changes the keys of one session's stores, until the session ends.
#[derive(Clone, Default)]
pub(crate) struct StoreKeys {
    /// Whether the session has ended. Held while a database is open here.
    ended: Arc<Mutex<bool>>,
}

impl StoreKeys {
    /// Waits until the start is over, then sees to the stores in `dir`.
    pub(crate) async fn lighten(self, dir: PathBuf, passphrase: String) {
        crate::tasks::time::sleep(AFTER_START).await;
        let done =
            crate::tasks::task::spawn_blocking(move || self.lighten_now(&dir, &passphrase)).await;
        if let Err(err) = done {
            warn!("changing the keys of the stores was interrupted: {err}");
        }
    }

    /// Once this returns, no database is open here and none will be: the files can
    /// be deleted, which Windows refuses while they are open.
    pub(crate) async fn stop(&self) {
        *self.ended.lock().await = true;
    }

    fn lighten_now(&self, dir: &Path, passphrase: &str) {
        if !is_random(passphrase) {
            return;
        }
        for name in DATABASES {
            match self.lighten_store(&dir.join(name), passphrase) {
                Ok(true) => info!("{name} opens with fewer rounds from now on"),
                Ok(false) => {}
                // It opens as before, only slower.
                Err(err) => warn!("the key of {name} stays as it is: {err:#}"),
            }
        }
    }

    /// Whether the key was changed. The database is not open while the rounds are
    /// computed, so [`Self::stop`] never waits for them.
    fn lighten_store(&self, database: &Path, passphrase: &str) -> Result<bool> {
        let Some(old) = self.unless_ended(|| read(database))?.flatten() else {
            return Ok(false);
        };
        let Some(new) = lighter(passphrase, &old)? else {
            return Ok(false);
        };
        let replaced = self.unless_ended(|| replace(database, &old, &new))?;
        Ok(replaced.unwrap_or(false))
    }

    fn unless_ended<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
        let ended = self.ended.blocking_lock();
        if *ended {
            return Ok(None);
        }
        work().map(Some)
    }
}

/// Whether `passphrase` is one that Diddy made up, as for every store. One that a
/// person may have chosen needs all the rounds.
fn is_random(passphrase: &str) -> bool {
    passphrase.len() == 32 && passphrase.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// The rounds it takes to open the encrypted key `exported`. An error for anything
/// but a key that is encrypted with a passphrase.
fn rounds(exported: &[u8]) -> Result<u32> {
    /// The part of the SDK's `EncryptedStoreCipher` that says so.
    #[derive(Deserialize)]
    struct Exported {
        kdf_info: Kdf,
    }
    #[derive(Deserialize)]
    enum Kdf {
        Pbkdf2ToChaCha20Poly1305 { rounds: u32 },
    }

    let exported: Exported =
        rmp_serde::from_slice(exported).context("it is stored in an unknown way")?;
    let Kdf::Pbkdf2ToChaCha20Poly1305 { rounds } = exported.kdf_info;
    Ok(rounds)
}

/// The key in `exported`, encrypted with the same passphrase and few rounds. `None`
/// if it has no more than that already.
fn lighter(passphrase: &str, exported: &[u8]) -> Result<Option<Vec<u8>>> {
    if rounds(exported)? <= FEW_ROUNDS {
        return Ok(None);
    }
    let cipher = StoreCipher::import(passphrase, exported)?;
    // Insecure for the passphrase of a person, whom the many rounds protect. This one
    // is random, see `is_random`. The SDK's way for those (`high_entropy_passphrase`)
    // would lock older versions of Diddy out.
    let light = cipher._insecure_export_fast_for_testing(passphrase)?;
    // Without its key a store is lost, so nothing is taken on trust.
    ensure!(
        rounds(&light)? <= FEW_ROUNDS,
        "the new one takes many rounds, too"
    );
    ensure!(
        is_same(&cipher, &StoreCipher::import(passphrase, &light)?),
        "the new one holds another key"
    );
    Ok(Some(light))
}

/// Whether what is stored with one of the two is found and read with the other.
fn is_same(one: &StoreCipher, other: &StoreCipher) -> bool {
    let probe = b"diddy";
    let found = one.hash_key(ROW, probe) == other.hash_key(ROW, probe);
    let read = one
        .encrypt_value_data(probe.to_vec())
        .and_then(|encrypted| other.decrypt_value_data(encrypted));
    found && read.is_ok_and(|read| read == probe)
}

/// A connection of our own, beside those of the SDK. It never makes a database: the
/// store may have been deleted.
fn open(database: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    Ok(connection)
}

/// The encrypted key in `database`, `None` if there is none.
fn read(database: &Path) -> Result<Option<Vec<u8>>> {
    if !database.is_file() {
        return Ok(None);
    }
    let value = open(database)?
        .query_row("SELECT value FROM kv WHERE key = ?1", (ROW,), |row| {
            row.get(0)
        })
        .optional()?;
    Ok(value)
}

/// Puts `new` in the place of `old`, in one step. `false` if something else is there
/// by now, which stays.
fn replace(database: &Path, old: &[u8], new: &[u8]) -> Result<bool> {
    let changed = open(database)?.execute(
        "UPDATE kv SET value = ?1 WHERE key = ?2 AND value = ?3",
        (new, ROW, old),
    )?;
    Ok(changed == 1)
}

#[cfg(test)]
mod tests {
    use matrix_sdk::{
        SqliteCryptoStore, SqliteEventCacheStore, SqliteMediaStore, SqliteStateStore,
        StateStore as _,
    };
    use matrix_sdk_base::crypto::store::CryptoStore as _;

    use super::*;
    use crate::service::store_config;
    use crate::session::random_string;

    /// Opens all four stores as the SDK does and keeps those that take a value.
    async fn open_all(
        dir: &Path,
        passphrase: &str,
    ) -> Result<(SqliteStateStore, SqliteCryptoStore)> {
        let config = store_config(dir, passphrase);
        SqliteEventCacheStore::open_with_config(&config).await?;
        SqliteMediaStore::open_with_config(&config).await?;
        Ok((
            SqliteStateStore::open_with_config(&config).await?,
            SqliteCryptoStore::open_with_config(&config).await?,
        ))
    }

    async fn lighten(keys: &StoreKeys, dir: &Path, passphrase: &str) {
        let (keys, dir, passphrase) = (keys.clone(), dir.to_path_buf(), passphrase.to_owned());
        tokio::task::spawn_blocking(move || keys.lighten_now(&dir, &passphrase))
            .await
            .unwrap();
    }

    fn stored_keys(dir: &Path) -> Vec<Vec<u8>> {
        DATABASES
            .iter()
            .map(|name| read(&dir.join(name)).unwrap().expect(name))
            .collect()
    }

    #[tokio::test]
    async fn every_store_opens_as_before_after_few_rounds() {
        let dir = tempfile::tempdir().unwrap();
        let passphrase = random_string(32);
        let (state, crypto) = open_all(dir.path(), &passphrase).await.unwrap();
        let value = b"kept".to_vec();
        state.set_custom_value(b"key", value.clone()).await.unwrap();
        crypto.set_custom_value("key", value.clone()).await.unwrap();
        drop((state, crypto));
        for key in stored_keys(dir.path()) {
            assert!(rounds(&key).unwrap() > FEW_ROUNDS);
        }

        lighten(&StoreKeys::default(), dir.path(), &passphrase).await;

        let light = stored_keys(dir.path());
        for key in &light {
            assert!(rounds(key).unwrap() <= FEW_ROUNDS);
            assert!(StoreCipher::import(&random_string(32), key).is_err());
        }
        let (state, crypto) = open_all(dir.path(), &passphrase).await.unwrap();
        assert_eq!(
            state.get_custom_value(b"key").await.unwrap(),
            Some(value.clone())
        );
        assert_eq!(crypto.get_custom_value("key").await.unwrap(), Some(value));
        assert!(open_all(dir.path(), &random_string(32)).await.is_err());

        // Nothing is left to do at the next start.
        lighten(&StoreKeys::default(), dir.path(), &passphrase).await;
        assert_eq!(stored_keys(dir.path()), light);
    }

    #[tokio::test]
    async fn a_store_that_is_open_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let passphrase = random_string(32);
        let (state, _crypto) = open_all(dir.path(), &passphrase).await.unwrap();
        let (before, after) = (b"before".to_vec(), b"after".to_vec());
        state.set_custom_value(b"1", before.clone()).await.unwrap();

        lighten(&StoreKeys::default(), dir.path(), &passphrase).await;
        for key in stored_keys(dir.path()) {
            assert!(rounds(&key).unwrap() <= FEW_ROUNDS);
        }

        state.set_custom_value(b"2", after.clone()).await.unwrap();
        // Both the store that was open and one opened with the new row.
        let (reopened, _crypto) = open_all(dir.path(), &passphrase).await.unwrap();
        for store in [&state, &reopened] {
            let (first, second) = (
                store.get_custom_value(b"1").await.unwrap(),
                store.get_custom_value(b"2").await.unwrap(),
            );
            assert_eq!(first, Some(before.clone()));
            assert_eq!(second, Some(after.clone()));
        }
    }

    #[tokio::test]
    async fn a_store_that_is_gone_is_not_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        lighten(&StoreKeys::default(), &gone, &random_string(32)).await;
        assert!(!gone.exists());

        // Deleted while the rounds were computed.
        let database = dir.path().join(DATABASES[0]);
        assert!(replace(&database, b"old", b"new").is_err());
        assert!(!database.exists());
    }

    #[tokio::test]
    async fn a_passphrase_a_person_may_have_chosen_keeps_its_rounds() {
        assert!(is_random(&random_string(32)));
        let sentence = "correct horse battery staple abc";
        assert_eq!(sentence.len(), 32);
        for passphrase in ["", "hunter2", sentence, random_string(31).as_str()] {
            assert!(!is_random(passphrase), "{passphrase}");
        }

        let dir = tempfile::tempdir().unwrap();
        open_all(dir.path(), sentence).await.unwrap();
        let before = stored_keys(dir.path());
        lighten(&StoreKeys::default(), dir.path(), sentence).await;
        assert_eq!(stored_keys(dir.path()), before);
    }

    #[tokio::test]
    async fn nothing_is_changed_once_the_session_has_ended() {
        let dir = tempfile::tempdir().unwrap();
        let passphrase = random_string(32);
        open_all(dir.path(), &passphrase).await.unwrap();
        let before = stored_keys(dir.path());

        let keys = StoreKeys::default();
        keys.stop().await;
        lighten(&keys, dir.path(), &passphrase).await;
        assert_eq!(stored_keys(dir.path()), before);
    }

    #[tokio::test]
    async fn a_key_that_was_changed_meanwhile_stays() {
        let dir = tempfile::tempdir().unwrap();
        open_all(dir.path(), &random_string(32)).await.unwrap();
        let database = dir.path().join(DATABASES[0]);
        let before = read(&database).unwrap();
        assert!(!replace(&database, b"what was read", b"new").unwrap());
        assert_eq!(read(&database).unwrap(), before);
    }

    #[test]
    fn a_key_in_doubt_is_not_encrypted_again() {
        let cipher = StoreCipher::new().unwrap();
        let export = cipher.export("right").unwrap();
        assert!(lighter("wrong", &export).is_err());
        assert!(lighter("right", b"{}").is_err());
        // The SDK's other way, without rounds.
        let with_key = cipher.export_with_key(&[1; 32]).unwrap();
        assert!(lighter("right", &with_key).is_err());

        let light = lighter("right", &export).unwrap().unwrap();
        assert!(is_same(
            &cipher,
            &StoreCipher::import("right", &light).unwrap()
        ));
        assert!(!is_same(&cipher, &StoreCipher::new().unwrap()));
        assert!(lighter("right", &light).unwrap().is_none());
    }
}
