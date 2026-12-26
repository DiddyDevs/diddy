#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use anyhow::{Context, Result};
use matrix_sdk::Client;
#[cfg(not(target_family = "wasm"))]
use matrix_sdk::{
    EVENT_CACHE_STORE_DATABASE_NAME, MEDIA_STORE_DATABASE_NAME, STATE_STORE_DATABASE_NAME,
};
use tracing::{info, warn};

use super::{Core, CoreFuture};
use crate::events::{CoreEvent, SessionState};

/// The SQLite databases that hold data the server can send again. The crypto
/// store sits in the same directory and is not among them.
#[cfg(not(target_family = "wasm"))]
const CACHE_DATABASES: [&str; 3] = [
    STATE_STORE_DATABASE_NAME,
    EVENT_CACHE_STORE_DATABASE_NAME,
    MEDIA_STORE_DATABASE_NAME,
];

/// The files to delete in a login's store directory: each cache database with
/// its write-ahead log and shared-memory file.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn cache_files(store_dir: &Path) -> Vec<PathBuf> {
    CACHE_DATABASES
        .iter()
        .flat_map(|name| {
            ["", "-wal", "-shm"].map(|suffix| store_dir.join(format!("{name}{suffix}")))
        })
        .collect()
}

/// Deletes [`cache_files`]; a file that is not there counts as deleted.
#[cfg(not(target_family = "wasm"))]
fn remove_cache_files(store_dir: &Path) -> Result<()> {
    for file in cache_files(store_dir) {
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("could not delete {}", file.display()));
            }
        }
    }
    Ok(())
}

/// Resets the "clearing" flag however [`Core::clear_cache`] ends.
struct ClearingGuard<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for ClearingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(not(target_family = "wasm"))]
impl Core {
    /// Deletes the local copy of the account's data and syncs again (#86).
    ///
    /// Stops sync, deletes the event cache, the media cache and the sync
    /// state, keeps the keys and the session, and restarts sync. The UI sees
    /// the session restore as on start-up. A second call while one runs does
    /// nothing.
    pub fn clear_cache(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            if core.inner.clearing_cache.swap(true, Ordering::AcqRel) {
                return Ok(());
            }
            let _guard = ClearingGuard(&core.inner.clearing_cache);
            let _session = core.inner.session_change.lock().await;
            core.clear_cache_inner().await
        })
    }

    async fn clear_cache_inner(&self) -> Result<()> {
        let active = self
            .stop_session()
            .await
            .context(diddy_i18n::t!("Not signed in."))?;
        info!("clearing the local cache");
        // Restarts sliding sync from scratch next time; the reset position is
        // saved in the crypto store, so this comes before closing the stores.
        active.sync.expire_sessions().await;
        // Lets in-flight writes finish and closes the databases, so their
        // files can be deleted (Windows refuses to delete open files).
        if let Err(err) = active.client.pause().await {
            warn!("closing the stores failed: {err:#}");
        }
        let store_dir = active.stored.store_dir.clone();
        drop(active);

        let removed = crate::tasks::task::spawn_blocking(move || remove_cache_files(&store_dir))
            .await
            .context("core task aborted")
            .and_then(|result| result);
        if let Err(err) = &removed {
            warn!("clearing the cache failed: {err:#}");
        }

        self.emit_no_rooms();
        // Starts sync again, on empty caches if the files are gone.
        match self.restore_inner().await {
            Ok(true) => {}
            Ok(false) => {
                self.emit(CoreEvent::Session(SessionState::LoggedOut));
                anyhow::bail!(diddy_i18n::t!(
                    "The session could not be found after clearing the cache."
                ));
            }
            Err(err) => {
                warn!("restoring the session after clearing the cache failed: {err:#}");
                self.emit(CoreEvent::Session(SessionState::LoggedOut));
                return Err(err.context(diddy_i18n::t!(
                    "Signing in again after clearing the cache failed."
                )));
            }
        }
        removed.context(diddy_i18n::t!("The cache could not be cleared."))
    }
}

impl Core {
    /// Whether some messages have not reached the server yet. Only the cache has
    /// them, so clearing it deletes them.
    pub fn has_unsent_messages(&self) -> CoreFuture<bool> {
        let core = self.clone();
        self.run(async move { has_unsent(&core.client().await?).await })
    }
}

async fn has_unsent(client: &Client) -> Result<bool> {
    let rooms = client
        .state_store()
        .load_rooms_with_unsent_requests()
        .await
        .map_err(matrix_sdk::Error::from)
        .map_err(crate::tasks::error)?;
    Ok(!rooms.is_empty())
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
    use matrix_sdk::ruma::room_id;
    use matrix_sdk::test_utils::mocks::MatrixMockServer;

    use super::*;

    #[tokio::test]
    async fn a_message_that_waits_for_the_connection_is_unsent() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room = server
            .sync_joined_room(&client, room_id!("!r:example.org"))
            .await;
        assert!(!has_unsent(&client).await.unwrap());
        client.send_queue().set_enabled(false).await;
        room.send_queue()
            .send(RoomMessageEventContent::text_plain("later").into())
            .await
            .unwrap();
        assert!(has_unsent(&client).await.unwrap());
    }

    #[test]
    fn cache_files_spare_the_crypto_store() {
        let files = cache_files(Path::new("store"));
        assert_eq!(files.len(), 9);
        assert!(
            files
                .iter()
                .all(|file| !file.to_string_lossy().contains("crypto"))
        );
        for name in [
            "matrix-sdk-state.sqlite3",
            "matrix-sdk-event-cache.sqlite3-wal",
            "matrix-sdk-media.sqlite3-shm",
        ] {
            assert!(files.contains(&Path::new("store").join(name)), "{name}");
        }
    }

    #[test]
    fn removing_deletes_the_caches_and_keeps_the_rest() {
        let dir = std::env::temp_dir().join(format!(
            "diddy-clear-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let kept = [
            "matrix-sdk-crypto.sqlite3",
            "matrix-sdk-crypto.sqlite3-wal",
            "other.json",
        ];
        for name in kept {
            std::fs::write(dir.join(name), b"keep").unwrap();
        }
        // Not every cache file exists; the missing ones are no error.
        for name in [
            "matrix-sdk-state.sqlite3",
            "matrix-sdk-event-cache.sqlite3-wal",
        ] {
            std::fs::write(dir.join(name), b"drop").unwrap();
        }

        remove_cache_files(&dir).unwrap();

        for file in cache_files(&dir) {
            assert!(!file.exists(), "{}", file.display());
        }
        for name in kept {
            assert!(dir.join(name).exists(), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(target_family = "wasm")]
impl Core {
    pub fn clear_cache(&self) -> CoreFuture<()> {
        self.run(async { anyhow::bail!("Clearing the IndexedDB cache is unavailable") })
    }
}
