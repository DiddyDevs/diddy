//! The per-plugin key-value store behind the `storage-*` host functions.
//!
//! One small JSON file per plugin. The limits are the reason a plugin cannot
//! fill the disk: plugins are untrusted, and they get no other way to write.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const MAX_KEY_BYTES: usize = 128;
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
pub const MAX_TOTAL_BYTES: usize = 1024 * 1024;
pub const MAX_KEYS: usize = 256;

#[derive(Debug)]
pub struct Storage {
    path: PathBuf,
    values: BTreeMap<String, String>,
    dirty: bool,
}

impl Storage {
    /// Opens the store at `path`. A missing file is an empty store; an
    /// unreadable one is too, so one corrupt file cannot keep a plugin from
    /// starting (the next write replaces it).
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let values = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            values,
            dirty: false,
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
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

/// Replaces `path` through a temporary file, so a crash leaves the old or the
/// new content and never half of one.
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn corrupt_file_opens_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("storage.json");
        fs::write(&path, "{ not json").expect("write");
        let mut storage = Storage::open(&path);
        assert_eq!(storage.get("a"), None);
        storage.set("a", "1").expect("set");
        storage.flush().expect("flush");
        assert_eq!(Storage::open(&path).get("a"), Some("1"));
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
