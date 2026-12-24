//! The mark the system keeps on a downloaded file, for the files saved or
//! opened from a message: SmartScreen, Office and Gatekeeper go by it.

use std::io;
use std::path::Path;

/// Marks the file at `path` as coming from the internet. Writes a file or
/// starts a process, so not for the UI thread. Not every file system can hold
/// the mark; the file is there all the same, so failing only logs, without the
/// path, which is the user's.
pub fn mark_from_internet(path: &Path) {
    if let Err(error) = write_mark(path) {
        tracing::warn!("could not mark a file as downloaded: {error}");
    }
}

/// What Windows keeps beside a downloaded file: it came from the internet zone.
#[cfg(any(windows, test))]
const ZONE_IDENTIFIER: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// The alternate data stream of `path` that holds [`ZONE_IDENTIFIER`].
#[cfg(any(windows, test))]
fn zone_identifier_path(path: &Path) -> std::path::PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    stream.into()
}

/// The arguments of `xattr` that put macOS's quarantine on `path`: flags, the
/// time in hex, who downloaded it.
#[cfg(any(target_os = "macos", test))]
fn quarantine_arguments(unix_seconds: u64, path: &Path) -> [std::ffi::OsString; 4] {
    [
        "-w".into(),
        "com.apple.quarantine".into(),
        format!("0081;{unix_seconds:x};Diddy;").into(),
        path.into(),
    ]
}

#[cfg(windows)]
fn write_mark(path: &Path) -> io::Result<()> {
    std::fs::write(zone_identifier_path(path), ZONE_IDENTIFIER)
}

#[cfg(target_os = "macos")]
fn write_mark(path: &Path) -> io::Result<()> {
    use std::process::{Command, Stdio};

    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let status = Command::new("/usr/bin/xattr")
        .args(quarantine_arguments(now, path))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("xattr ended with {status}")))
    }
}

/// Linux has no such mark.
#[cfg(not(any(windows, target_os = "macos")))]
fn write_mark(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_says_that_the_file_came_from_the_internet() {
        assert_eq!(ZONE_IDENTIFIER, "[ZoneTransfer]\r\nZoneId=3\r\n");
        assert_eq!(
            zone_identifier_path(Path::new("a b/setup.exe")),
            Path::new("a b/setup.exe:Zone.Identifier")
        );
        assert_eq!(
            quarantine_arguments(0x6700_00ff, Path::new("/x/-y z")),
            [
                "-w",
                "com.apple.quarantine",
                "0081;670000ff;Diddy;",
                "/x/-y z"
            ]
            .map(std::ffi::OsString::from)
        );
    }

    /// A video is marked under its download name and renamed before it is
    /// opened, so the mark has to move with it.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn the_mark_is_on_the_file_and_stays_with_it_when_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        std::fs::write(&part, b"video").unwrap();
        mark_from_internet(&part);
        let file = dir.path().join("a.mp4");
        std::fs::rename(&part, &file).unwrap();
        #[cfg(windows)]
        assert_eq!(
            std::fs::read_to_string(zone_identifier_path(&file)).unwrap(),
            ZONE_IDENTIFIER
        );
        #[cfg(target_os = "macos")]
        {
            let read = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&file)
                .output()
                .unwrap();
            assert!(read.stdout.starts_with(b"0081;"), "{read:?}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"video");
    }
}
