//! Whether this process has a profile to itself.
//!
//! The SDK can let processes share its stores with a lock of its own, which it
//! renews every 50 ms with a write to the crypto database: an idle, signed-in
//! app wrote 12 GB a day. So Diddy takes an OS lock on the profile once, for as
//! long as the process lives, and opens the stores without the SDK's lock.

use std::path::Path;

use matrix_sdk::cross_process_lock::CrossProcessLockConfig;

/// The lock file in the profile root. It is empty: only the lock on it counts.
#[cfg(not(target_family = "wasm"))]
const FILE: &str = "profile.lock";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// This process has the profile, until it ends.
    Ours,
    /// Another process has it.
    Taken,
    /// The file system cannot lock files, or the file cannot be made.
    Unknown,
}

/// Takes the profile in `root` for this process, unless another one has it.
/// Asking again gives the same answer as long as this process holds it.
#[cfg(not(target_family = "wasm"))]
pub fn claim(root: &Path) -> Claim {
    use std::fs::{File, TryLockError};
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};

    /// Kept open: closing a file gives its lock up.
    static HELD: Mutex<Vec<(PathBuf, File)>> = Mutex::new(Vec::new());

    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    if held.iter().any(|(path, _)| path == root) {
        return Claim::Ours;
    }
    let file = std::fs::create_dir_all(root).and_then(|()| {
        crate::private_file::open(&root.join(FILE), &crate::private_file::options())
    });
    let locked = match file {
        Ok(file) => file.try_lock().map(|()| file),
        Err(err) => Err(TryLockError::Error(err)),
    };
    match locked {
        Ok(file) => {
            held.push((root.to_path_buf(), file));
            Claim::Ours
        }
        Err(TryLockError::WouldBlock) => Claim::Taken,
        Err(TryLockError::Error(err)) => {
            tracing::warn!("the profile cannot be locked: {err}");
            Claim::Unknown
        }
    }
}

/// How the stores of the profile in `root` are locked: without the SDK's lock
/// while this process has the profile to itself.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn store_lock(root: &Path) -> CrossProcessLockConfig {
    lock_for(claim(root))
}

/// The tabs of a browser share its storage, but `start.js` lets only one of them run Diddy.
///
/// Both the stores and the client ask here. A client that is told of other processes renews the
/// lock even if its stores were opened without it.
#[cfg(target_family = "wasm")]
pub(crate) fn store_lock(_: &Path) -> CrossProcessLockConfig {
    lock_for(if crate::browser_storage::only_tab() {
        Claim::Ours
    } else {
        Claim::Unknown
    })
}

fn lock_for(claim: Claim) -> CrossProcessLockConfig {
    match claim {
        Claim::Ours => CrossProcessLockConfig::SingleProcess,
        // The name the SDK's builder uses by default.
        Claim::Taken | Claim::Unknown => CrossProcessLockConfig::multi_process("main"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_profile_of_our_own_goes_without_the_lock() {
        assert!(matches!(
            lock_for(Claim::Ours),
            CrossProcessLockConfig::SingleProcess
        ));
        for claim in [Claim::Taken, Claim::Unknown] {
            assert_eq!(lock_for(claim).holder_name(), Some("main"));
        }
    }

    #[test]
    fn the_profile_is_ours_until_the_process_ends() {
        let dir = tempfile::tempdir().unwrap();
        // It is made if need be.
        let root = dir.path().join("profile");
        assert_eq!(claim(&root), Claim::Ours);
        assert_eq!(claim(&root), Claim::Ours);
        // What another process sees.
        let other = std::fs::File::options()
            .write(true)
            .open(root.join(FILE))
            .unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
    }

    #[test]
    fn a_profile_another_process_has_is_shared_with_care() {
        let dir = tempfile::tempdir().unwrap();
        let other = std::fs::File::create(dir.path().join(FILE)).unwrap();
        other.try_lock().unwrap();
        assert_eq!(claim(dir.path()), Claim::Taken);
        assert_eq!(store_lock(dir.path()).holder_name(), Some("main"));
        drop(other);
        assert_eq!(claim(dir.path()), Claim::Ours);
        assert_eq!(store_lock(dir.path()).holder_name(), None);
    }
}
