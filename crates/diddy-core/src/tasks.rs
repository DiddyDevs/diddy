//! SDK work must resume in microtasks on the web so IndexedDB transactions
//! remain live between requests. Native clients use the Tokio worker pool.
#[cfg(not(target_family = "wasm"))]
pub(crate) use std::marker::{Send as SendOutsideWasm, Sync as SyncOutsideWasm};
#[cfg(not(target_family = "wasm"))]
pub(crate) use tokio::{spawn, task, time};

#[cfg(target_family = "wasm")]
pub(crate) use matrix_sdk_common::{SendOutsideWasm, SyncOutsideWasm, executor::spawn};

#[cfg(target_family = "wasm")]
pub(crate) mod task {
    pub use matrix_sdk_common::executor::{AbortHandle, JoinHandle};
    pub fn spawn_blocking<T: 'static>(f: impl FnOnce() -> T + 'static) -> JoinHandle<T> {
        super::spawn(async move { f() })
    }
}

#[cfg(target_family = "wasm")]
pub(crate) mod time {
    pub use matrix_sdk_common::sleep::sleep;
    use std::time::Duration;
    pub use web_time::Instant;

    pub async fn sleep_until(at: Instant) {
        sleep(at.saturating_duration_since(Instant::now())).await;
    }

    pub async fn timeout<F: IntoFuture>(
        duration: Duration,
        future: F,
    ) -> Result<F::Output, matrix_sdk_common::timeout::ElapsedError> {
        matrix_sdk_common::timeout::timeout(future.into_future(), duration).await
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) use tokio::fs;
#[cfg(target_family = "wasm")]
pub(crate) mod fs {
    use crate::browser_storage;
    use std::{
        io::{Error, Result},
        path::Path,
    };
    pub async fn write(path: impl AsRef<Path>, data: String) -> Result<()> {
        browser_storage::write(path, data)
    }
    pub async fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
        String::from_utf8(browser_storage::read(path)?).map_err(Error::other)
    }
    pub async fn remove_file(path: impl AsRef<Path>) -> Result<()> {
        browser_storage::remove_file(path)
    }
    pub async fn create_dir_all(_: impl AsRef<Path>) -> Result<()> {
        Ok(())
    }
    pub async fn metadata(path: impl AsRef<Path>) -> Result<std::fs::Metadata> {
        std::fs::metadata(path)
    }
    pub async fn remove_dir_all(path: impl AsRef<Path>) -> Result<()> {
        browser_storage::remove_dir_all(path)
    }
}

// Browser SDK errors may hold JS values, which cannot cross threads.
// Keep the original error chain on platforms where anyhow can own it.
#[cfg(target_family = "wasm")]
pub(crate) fn error(err: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("{err:#}")
}
#[cfg(not(target_family = "wasm"))]
pub(crate) fn error(err: impl Into<anyhow::Error>) -> anyhow::Error {
    err.into()
}
