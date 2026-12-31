//! The per-plugin key-value store behind the `storage-*` host functions.
//!
//! One small JSON file per plugin. The limits are the reason a plugin cannot
//! fill the disk: plugins are untrusted, and they get no other way to write.

use std::collections::BTreeMap;
#[cfg(not(target_family = "wasm"))]
use std::fs::{self, OpenOptions};
use std::io;
#[cfg(not(target_family = "wasm"))]
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

pub const MAX_KEY_BYTES: usize = 128;
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
pub const MAX_TOTAL_BYTES: usize = 1024 * 1024;
pub const MAX_KEYS: usize = 256;

#[derive(Debug)]
pub struct Storage {
    path: PathBuf,
    values: BTreeMap<String, String>,
    dirty: bool,
    /// The file holds values that could not be read: it is not written.
    blocked: bool,
}

impl Storage {
    /// Opens the store at `path`. A missing file is an empty store. A damaged
    /// one is too, after a copy of it was kept, so one corrupt file cannot keep
    /// a plugin from starting. One that cannot be read takes no values.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let result = read_json(&path);
        Self::from_read(path, result)
    }

    fn from_read(path: PathBuf, result: io::Result<Option<BTreeMap<String, String>>>) -> Self {
        let (values, blocked) = match result {
            Ok(values) => (values.unwrap_or_default(), false),
            Err(err) => {
                tracing::warn!("reading {} failed: {err}", path.display());
                (BTreeMap::new(), true)
            }
        };
        Self {
            path,
            values,
            dirty: false,
            blocked,
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        if self.blocked {
            return Err("the saved values cannot be read, so nothing is stored".into());
        }
        if key.is_empty() || key.len() > MAX_KEY_BYTES {
            return Err(format!("keys must be 1 to {MAX_KEY_BYTES} bytes"));
        }
        if value.len() > MAX_VALUE_BYTES {
            return Err(format!("values must be at most {MAX_VALUE_BYTES} bytes"));
        }
        let is_new = !self.values.contains_key(key);
        if is_new && self.values.len() >= MAX_KEYS {
            return Err(format!("at most {MAX_KEYS} keys are allowed"));
        }
        let old = self.values.get(key).map_or(0, |v| key.len() + v.len());
        if self.total_bytes() - old + key.len() + value.len() > MAX_TOTAL_BYTES {
            return Err("the storage quota is used up".into());
        }
        self.values.insert(key.to_owned(), value.to_owned());
        self.dirty = true;
        Ok(())
    }

    pub fn delete(&mut self, key: &str) {
        if self.values.remove(key).is_some() {
            self.dirty = true;
        }
    }

    fn total_bytes(&self) -> usize {
        self.values.iter().map(|(k, v)| k.len() + v.len()).sum()
    }

    /// Writes the store if it changed since the last flush. Called after each
    /// plugin call rather than on every `set`, so a plugin that stores in a
    /// loop costs one write.
    pub fn flush(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        write_atomic(&self.path, &serde_json::to_vec(&self.values)?)?;
        self.dirty = false;
        Ok(())
    }
}

/// Reads a JSON file of this crate: `None` when there is none, or when it is
/// damaged and a copy of it was kept, so that it may be written over. An error
/// when it must not be written.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => Ok(Some(value)),
        Err(err) => {
            tracing::warn!("{} is damaged: {err}", path.display());
            keep_copy(path, &bytes)?;
            Ok(None)
        }
    }
}

/// Writes `contents` of `path` to `<name>.unreadable` (`.unreadable-2` and so
/// on), unless a copy of them is there already.
#[cfg(not(target_family = "wasm"))]
fn keep_copy(path: &Path, contents: &[u8]) -> io::Result<()> {
    for number in 1..100 {
        let mut name = path.as_os_str().to_owned();
        name.push(".unreadable");
        if number > 1 {
            name.push(format!("-{number}"));
        }
        match OpenOptions::new().write(true).create_new(true).open(&name) {
            Ok(mut copy) => return copy.write_all(contents),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(&name)? == contents {
                    return Ok(());
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Replaces `path` through a temporary file, so a crash leaves the old or the
/// new content and never half of one.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    fs::write(&temporary, bytes)?;
    // Windows cannot rename over an existing file with `fs::rename` on every
    // filesystem, std handles it (MoveFileEx with replace), so one call is enough.
    fs::rename(&temporary, path)
}

#[cfg(target_family = "wasm")]
fn browser_storage() -> io::Result<web_sys::Storage> {
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .ok_or_else(|| io::Error::other("Browser storage unavailable"))
}
#[cfg(target_family = "wasm")]
pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let storage = browser_storage()?;
    read_browser_json(
        &format!("diddy:{}", path.display()),
        |key| {
            storage
                .get_item(key)
                .map_err(|_| io::Error::other("Cannot read plugin settings"))
        },
        |key, value| {
            storage
                .set_item(key, value)
                .map_err(|_| io::Error::other("Cannot back up plugin settings"))
        },
    )
}

// Leave the original in place until the next write, just like keep_copy.
#[cfg(any(target_family = "wasm", test))]
fn read_browser_json<T: DeserializeOwned>(
    key: &str,
    get: impl Fn(&str) -> io::Result<Option<String>>,
    put: impl FnOnce(&str, &str) -> io::Result<()>,
) -> io::Result<Option<T>> {
    let Some(raw) = get(key)? else {
        return Ok(None);
    };
    match serde_json::from_str(&raw) {
        Ok(value) => return Ok(Some(value)),
        Err(err) => tracing::warn!("{key} is damaged: {err}"),
    }
    for number in 1..100 {
        let backup = if number == 1 {
            format!("{key}.unreadable")
        } else {
            format!("{key}.unreadable-{number}")
        };
        match get(&backup)? {
            Some(copy) if copy == raw => return Ok(None),
            Some(_) => {}
            None => {
                put(&backup, &raw)?;
                return Ok(None);
            }
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(target_family = "wasm")]
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    browser_storage()?
        .set_item(
            &format!("diddy:{}", path.display()),
            std::str::from_utf8(bytes).map_err(io::Error::other)?,
        )
        .map_err(|_| io::Error::other("Cannot save plugin settings"))
}

#[cfg(target_family = "wasm")]
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    browser_storage()?
        .remove_item(&format!("diddy:{}", path.display()))
        .map_err(|_| io::Error::other("Cannot remove plugin data"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "diddy:storage.json";

    fn open_browser(items: &mut BTreeMap<String, String>, full: bool) -> Storage {
        let items = std::cell::RefCell::new(items);
        let result = read_browser_json(
            KEY,
            |key| Ok(items.borrow().get(key).cloned()),
            |key, value| {
                if full {
                    return Err(io::Error::other("quota exceeded"));
                }
                items.borrow_mut().insert(key.into(), value.into());
                Ok(())
            },
        );
        Storage::from_read(KEY.into(), result)
    }

    #[test]
    fn browser_reuses_a_backup_before_allowing_new_values() {
        let mut items = BTreeMap::from([
            (KEY.into(), " broken {".into()),
            ("diddy:storage.json.unreadable".into(), "older".into()),
        ]);
        let mut store = open_browser(&mut items, false);
        store.set("a", "1").expect("recovered");
        assert_eq!(items[KEY], " broken {");
        assert_eq!(items["diddy:storage.json.unreadable"], "older");
        assert_eq!(items["diddy:storage.json.unreadable-2"], " broken {");

        let mut reopened = open_browser(&mut items, true);
        reopened.set("a", "2").expect("no second backup needed");
        assert_eq!(items.len(), 3);
        items.insert(
            KEY.into(),
            serde_json::to_string(&reopened.values).expect("serialize"),
        );
        assert_eq!(open_browser(&mut items, false).get("a"), Some("2"));
        assert_eq!(items["diddy:storage.json.unreadable-2"], " broken {");
    }

    #[test]
    fn browser_blocks_writes_until_the_backup_fits() {
        let mut items = BTreeMap::from([(KEY.into(), "not json".into())]);
        assert!(open_browser(&mut items, true).set("a", "1").is_err());
        assert_eq!(items.len(), 1);
        assert_eq!(items[KEY], "not json");
        open_browser(&mut items, false)
            .set("a", "1")
            .expect("retry");
        assert_eq!(items["diddy:storage.json.unreadable"], "not json");
    }

    #[test]
    fn a_file_that_cannot_be_used_is_not_lost() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("storage.json");
        fs::write(&path, "not json").expect("write");
        let mut storage = Storage::open(&path);
        storage.set("a", "1").expect("set");
        storage.flush().expect("flush");
        assert_eq!(
            fs::read_to_string(dir.path().join("storage.json.unreadable")).expect("copy"),
            "not json"
        );

        fs::remove_file(&path).expect("remove");
        fs::create_dir(&path).expect("directory");
        assert!(Storage::open(&path).set("a", "1").is_err());
    }

    #[test]
    fn values_persist_across_opens_after_flush() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("data").join("storage.json");
        let mut storage = Storage::open(&path);
        storage.set("city", "Bonn").expect("set");
        assert_eq!(storage.get("city"), Some("Bonn"));
        // Not written until flushed.
        assert!(!path.exists());
        storage.flush().expect("flush");
        assert_eq!(Storage::open(&path).get("city"), Some("Bonn"));
    }

    #[test]
    fn delete_removes_the_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("storage.json");
        let mut storage = Storage::open(&path);
        storage.set("a", "1").expect("set");
        storage.flush().expect("flush");
        storage.delete("a");
        storage.flush().expect("flush");
        assert_eq!(Storage::open(&path).get("a"), None);
    }

    #[test]
    fn limits_are_enforced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut storage = Storage::open(dir.path().join("s.json"));
        assert!(storage.set("", "x").is_err());
        assert!(storage.set(&"k".repeat(MAX_KEY_BYTES + 1), "x").is_err());
        assert!(storage.set("k", &"v".repeat(MAX_VALUE_BYTES + 1)).is_err());
        assert!(storage.set("k", &"v".repeat(MAX_VALUE_BYTES)).is_ok());

        // Fill the quota with distinct keys of maximal size.
        let mut stored = 0;
        for i in 0..MAX_KEYS {
            if storage
                .set(&format!("key-{i}"), &"v".repeat(MAX_VALUE_BYTES))
                .is_err()
            {
                break;
            }
            stored += 1;
        }
        assert!(
            stored < MAX_KEYS,
            "the byte quota must stop before the key cap"
        );
        assert!(storage.total_bytes() <= MAX_TOTAL_BYTES);
    }

    #[test]
    fn key_count_is_capped_and_overwrites_stay_possible() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut storage = Storage::open(dir.path().join("s.json"));
        for i in 0..MAX_KEYS {
            storage.set(&format!("k{i}"), "x").expect("within cap");
        }
        assert!(storage.set("one-too-many", "x").is_err());
        assert!(storage.set("k0", "changed").is_ok());
    }
}
