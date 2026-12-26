//! Small JSON records only. Matrix databases live in IndexedDB.
use std::{
    io::{Error, ErrorKind, Result},
    path::Path,
};

fn storage() -> Result<web_sys::Storage> {
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .ok_or_else(|| Error::other("browser storage is unavailable"))
}

fn key(path: &Path) -> String {
    format!("diddy:{}", path.display())
}

/// Whether the browser has the lock with which `start.js` keeps Diddy to one
/// tab. Pages without HTTPS have none, except on localhost.
pub fn only_tab() -> bool {
    use web_sys::js_sys::Reflect;

    web_sys::window()
        .and_then(|window| Reflect::get(&window.navigator(), &"locks".into()).ok())
        .is_some_and(|locks| locks.is_truthy())
}

pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    storage()?
        .get_item(&key(path.as_ref()))
        .map_err(|_| Error::other("cannot read browser storage"))?
        .map(String::into_bytes)
        .ok_or_else(|| ErrorKind::NotFound.into())
}
pub fn write(path: impl AsRef<Path>, data: String) -> Result<()> {
    storage()?
        .set_item(&key(path.as_ref()), &data)
        .map_err(|_| Error::other("cannot write browser storage"))
}
pub fn remove_file(path: impl AsRef<Path>) -> Result<()> {
    storage()?
        .remove_item(&key(path.as_ref()))
        .map_err(|_| Error::other("cannot remove browser record"))
}

pub fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    String::from_utf8(read(path)?).map_err(Error::other)
}

pub fn create_dir_all(_: impl AsRef<Path>) -> Result<()> {
    Ok(())
}

pub fn remove_dir_all(path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    if path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|parent| parent == "stores")
    {
        // The SDK keeps independent IndexedDB databases under the same prefix.
        // Deletions stay queued until the SDK releases its open connections.
        let factory = web_sys::window()
            .and_then(|w| w.indexed_db().ok().flatten())
            .ok_or_else(|| Error::other("IndexedDB is unavailable"))?;
        for suffix in [
            "",
            "::matrix-sdk-state",
            "::matrix-sdk-crypto",
            "::matrix-sdk-crypto-meta",
            "::event_cache",
            "::media",
        ] {
            factory
                .delete_database(&format!("{}{suffix}", path.display()))
                .map_err(|_| Error::other("cannot delete IndexedDB store"))?;
        }
    } else if path.parent() == Some(Path::new("/diddy/accounts")) {
        let storage = storage()?;
        let prefix = format!("{}/", key(path));
        let failed = |_| Error::other("cannot remove account data");
        for i in (0..storage.length().map_err(failed)?).rev() {
            if let Some(name) = storage.key(i).map_err(failed)?
                && name.starts_with(&prefix)
            {
                storage.remove_item(&name).map_err(failed)?;
            }
        }
    } else {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(())
}

/// Names directly below a virtual directory, without opening their contents.
pub fn files(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let storage = storage()?;
    let prefix = format!("{}/", key(dir));
    let failed = |_| Error::other("cannot list browser records");
    let mut paths = Vec::new();
    for index in 0..storage.length().map_err(failed)? {
        if let Some(key) = storage.key(index).map_err(failed)?
            && let Some(name) = key.strip_prefix(&prefix)
            && !name.is_empty()
            && !name.contains('/')
        {
            paths.push(dir.join(name));
        }
    }
    Ok(paths)
}
