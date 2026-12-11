//! Settings → Devices → Local Backup: the room keys as a passphrase-protected
//! file (#81). The file is the usual Megolm key export (`-----BEGIN MEGOLM
//! SESSION DATA-----`), so files of the previous client, Element and other
//! clients import here and the other way round.

use std::path::PathBuf;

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
            client
                .encryption()
                .export_room_keys(path, &passphrase, |_| true)
                .await
                .context("Could not export the keys")?;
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
