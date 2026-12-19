//! Settings → Devices → Local Backup: the room keys as a passphrase-protected
//! file (#81). The file is the usual Megolm key export (`-----BEGIN MEGOLM
//! SESSION DATA-----`), so files of the previous client, Element and other
//! clients import here and the other way round.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use matrix_sdk::encryption::{KeyExportError, RoomKeyImportError};

use crate::service::{Core, CoreFuture};

/// The file name the save dialog suggests, as in the previous client.
pub const KEY_EXPORT_FILE_NAME: &str = "diddy-keys.txt";

/// What the user is told when an import fails. The wording of the previous
/// client (Element's) for a wrong passphrase and for a file that is no key
/// export.
pub fn import_error_message(error: &RoomKeyImportError) -> String {
    match error {
        RoomKeyImportError::Export(KeyExportError::InvalidMac) => {
            "Authentication check failed: Incorrect password?".to_owned()
        }
        RoomKeyImportError::Export(
            KeyExportError::InvalidHeaders
            | KeyExportError::UnsupportedVersion
            | KeyExportError::InvalidUtf8(_)
            | KeyExportError::Json(_)
            | KeyExportError::Decode(_),
        ) => "Not a valid keyfile".to_owned(),
        RoomKeyImportError::Export(KeyExportError::Io(err)) | RoomKeyImportError::Io(err) => {
            format!("Could not read the file: {err}")
        }
        RoomKeyImportError::StoreClosed => {
            "Encryption is not ready yet. Try again in a moment.".to_owned()
        }
        other => other.to_string(),
    }
}

/// A directory only the user can enter (`0700` on Unix), next to `target`
/// so the final rename stays on one filesystem. Removed when dropped.
fn staging_dir(target: &Path) -> anyhow::Result<tempfile::TempDir> {
    let parent = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    tempfile::Builder::new()
        .prefix(".diddy-keys-")
        .tempdir_in(parent)
        .with_context(|| format!("Could not write to {}", parent.display()))
}

/// Narrows the exported file to the user and moves it onto `target`.
fn finish_export(staged: &Path, target: &Path) -> anyhow::Result<()> {
    // Flushing needs write access on Windows.
    let file = crate::private_file::open(staged, std::fs::OpenOptions::new().write(true))?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(staged, target).with_context(|| format!("Could not write {}", target.display()))
}

impl Core {
    /// Writes every room key this device has to `path`, encrypted with the
    /// passphrase (#81).
    pub fn export_room_keys(&self, path: PathBuf, passphrase: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            if passphrase.is_empty() {
                bail!("Enter a password.");
            }
            let client = core.client().await?;
            // The SDK writes the file in place with the umask's permissions.
            // It writes into a private directory beside the target instead,
            // and the finished file then replaces the target in one rename,
            // so a failed export leaves an older one as it was.
            let staging = staging_dir(&path)?;
            let staged = staging.path().join(KEY_EXPORT_FILE_NAME);
            client
                .encryption()
                .export_room_keys(staged.clone(), &passphrase, |_| true)
                .await
                .context("Could not export the keys")?;
            tokio::task::spawn_blocking(move || finish_export(&staged, &path))
                .await
                .context("Could not export the keys")??;
            drop(staging);
            Ok(())
        })
    }

    /// Reads room keys from a key export; resolves to how many of them were
    /// new to this device (#81).
    pub fn import_room_keys(&self, path: PathBuf, passphrase: String) -> CoreFuture<u64> {
        let core = self.clone();
        self.run(async move {
            if passphrase.is_empty() {
                bail!("Enter the password.");
            }
            let client = core.client().await?;
            let result = client
                .encryption()
                .import_room_keys(path, &passphrase)
                .await
                .map_err(|err| anyhow::anyhow!(import_error_message(&err)))?;
            Ok(u64::try_from(result.imported_count).unwrap_or(u64::MAX))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_export_replaces_the_old_one_privately() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("keys.txt");
        std::fs::write(&target, "old export").unwrap();
        let staging = staging_dir(&target).unwrap();
        let staged = staging.path().join(KEY_EXPORT_FILE_NAME);
        // A failed export leaves the old file.
        drop(staging_dir(&target).unwrap());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old export");

        std::fs::write(&staged, "new export").unwrap();
        finish_export(&staged, &target).unwrap();
        drop(staging);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new export");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["keys.txt"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn wrong_passphrase_reads_like_the_previous_client() {
        let error = RoomKeyImportError::Export(KeyExportError::InvalidMac);
        assert_eq!(
            import_error_message(&error),
            "Authentication check failed: Incorrect password?"
        );
    }

    #[test]
    fn files_that_are_no_key_export_say_so() {
        for error in [
            KeyExportError::InvalidHeaders,
            KeyExportError::UnsupportedVersion,
        ] {
            assert_eq!(
                import_error_message(&RoomKeyImportError::Export(error)),
                "Not a valid keyfile"
            );
        }
    }

    #[test]
    fn unreadable_files_name_the_cause() {
        let error = RoomKeyImportError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such file",
        ));
        assert_eq!(
            import_error_message(&error),
            "Could not read the file: no such file"
        );
    }
}
