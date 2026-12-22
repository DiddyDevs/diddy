//! Files that only the user may read: settings, accounts, drafts, logs,
//! downloaded media, key exports. On Unix they get mode `0600` whatever the
//! umask says (a umask of 0 would otherwise make them world-writable), and a
//! file that exists with wider permissions is narrowed when it is opened.
//! On Windows new files inherit the ACL of the user's profile folder, which
//! is already private.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// Owner read and write, nothing for group and others.
#[cfg(unix)]
const MODE: u32 = 0o600;

/// Options that create a file as private. Add `read`, `append`,
/// `truncate` or `create_new` as needed.
pub fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(MODE);
    }
    options
}

/// Creates (or truncates) a private file at `path`.
pub fn create(path: &Path) -> io::Result<File> {
    open(path, options().truncate(true))
}

/// Opens a private file for appending, creating it if needed.
pub fn append(path: &Path) -> io::Result<File> {
    open(path, options().append(true))
}

/// Opens `path` with `options` and narrows an existing file that is open to
/// others: `mode` only applies to files that are created.
pub fn open(path: &Path, options: &OpenOptions) -> io::Result<File> {
    let file = options.open(path)?;
    restrict(&file)?;
    Ok(file)
}

#[cfg(unix)]
fn restrict(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = file.metadata()?.permissions().mode();
    if is_open_to_others(mode) {
        file.set_permissions(std::fs::Permissions::from_mode(mode & 0o700))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn restrict(_: &File) -> io::Result<()> {
    Ok(())
}

/// Whether a Unix mode gives group or others any access.
pub fn is_open_to_others(mode: u32) -> bool {
    mode & 0o077 != 0
}

/// Replaces `path` with `contents` atomically: a private temporary file
/// next to it is written, flushed to disk and renamed over it, so a crash
/// leaves either the old file or the new one, never half of one. The
/// temporary file has a random name, so two writers do not share it.
pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(dir)?;
    // tempfile creates its files with mode 0600 on Unix.
    let mut file = tempfile::Builder::new()
        .prefix(".diddy-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    file.write_all(contents.as_ref())?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// `<name>.unreadable`, then `<name>.unreadable-2` and so on.
fn unreadable_names(path: &Path) -> impl Iterator<Item = PathBuf> {
    (1..).map(move |number| {
        let mut name = path.as_os_str().to_owned();
        name.push(".unreadable");
        if number > 1 {
            name.push(format!("-{number}"));
        }
        PathBuf::from(name)
    })
}

/// Renames a file whose contents cannot be used to `<name>.unreadable`
/// (`.unreadable-2` and so on when that is taken), so that the next write
/// does not replace it. Returns where it went.
pub fn set_aside(path: &Path) -> io::Result<PathBuf> {
    for target in unreadable_names(path) {
        if !target.try_exists()? {
            std::fs::rename(path, &target)?;
            return Ok(target);
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Like [`set_aside`], but `path` stays: `contents`, what it holds, are
/// written next to it. A copy with the same contents is not made twice.
/// Returns where the copy is.
pub fn keep_copy(path: &Path, contents: &[u8]) -> io::Result<PathBuf> {
    for target in unreadable_names(path) {
        match std::fs::read(&target) {
            Ok(there) if there == contents => return Ok(target),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                write(&target, contents)?;
                return Ok(target);
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_made_once_per_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write(&path, "one").unwrap();
        let first = keep_copy(&path, b"one").unwrap();
        assert_eq!(keep_copy(&path, b"one").unwrap(), first);
        let second = keep_copy(&path, b"two").unwrap();
        assert_eq!(second, dir.path().join("settings.json.unreadable-2"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one");
    }

    #[test]
    fn a_file_set_aside_does_not_replace_an_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write(&path, "one").unwrap();
        let first = set_aside(&path).unwrap();
        write(&path, "two").unwrap();
        let second = set_aside(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(first, dir.path().join("settings.json.unreadable"));
        assert_eq!(second, dir.path().join("settings.json.unreadable-2"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "two");
    }

    #[test]
    fn only_owner_bits_are_private() {
        assert!(!is_open_to_others(0o600));
        assert!(!is_open_to_others(0o700));
        assert!(is_open_to_others(0o640));
        assert!(is_open_to_others(0o604));
        assert!(is_open_to_others(0o666));
    }

    #[test]
    fn writes_replace_the_file_and_leave_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        write(&path, "one").unwrap();
        write(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["settings.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private_whatever_was_there() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let written = dir.path().join("written");
        std::fs::write(&written, "old").unwrap();
        std::fs::set_permissions(&written, std::fs::Permissions::from_mode(0o666)).unwrap();
        write(&written, "new").unwrap();
        assert_eq!(mode(&written), 0o600);

        let log = dir.path().join("log");
        std::fs::write(&log, "old").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        append(&log).unwrap().write_all(b" more").unwrap();
        assert_eq!(mode(&log), 0o600);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "old more");

        let created = dir.path().join("created");
        create(&created).unwrap();
        assert_eq!(mode(&created), 0o600);
    }
}
