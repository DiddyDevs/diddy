use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The file is moved aside once it would grow past this.
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

const FILE_NAME: &str = "app.log";
const OLD_FILE_NAME: &str = "app.log.old";

/// The log folder for `os` (as in [`std::env::consts::OS`]), from the
/// environment variables that `var` returns.
fn log_dir_for(os: &str, var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let non_empty = |name: &str| var(name).filter(|value| !value.is_empty());
    // A separate folder, e.g. for test instances next to a real Diddy.
    if let Some(dir) = non_empty("DIDDY_LOG_DIR") {
        return Some(PathBuf::from(dir));
    }
    match os {
        "macos" => non_empty("HOME").map(|home| Path::new(&home).join("Library/Logs/Diddy")),
        "windows" => {
            non_empty("LOCALAPPDATA").map(|dir| Path::new(&dir).join("Diddy").join("Logs"))
        }
        _ => non_empty("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| non_empty("HOME").map(|home| Path::new(&home).join(".local/state")))
            .map(|dir| dir.join("diddy")),
    }
}

/// The folder of the log file on this system; `None` without a home folder.
pub fn log_dir() -> Option<PathBuf> {
    log_dir_for(std::env::consts::OS, |name| std::env::var(name).ok())
}

/// The log file on this system; `None` without a home folder.
pub fn log_file() -> Option<PathBuf> {
    log_dir().map(|dir| dir.join(FILE_NAME))
}

/// The log files for a diagnostic report, the previous one first (#686). A
/// file that is not there is left out; one that cannot be read is an error.
/// A file larger than the rotation allows (rotation failed) is cut to its end.
pub fn read_recent() -> io::Result<Vec<crate::log_redact::LogText>> {
    let dir = log_dir().ok_or_else(|| io::Error::other("no log folder on this system"))?;
    read_recent_in(&dir)
}

const REPORT_BYTES: u64 = 2 * MAX_LOG_BYTES;

fn read_suffix(mut file: File, len: u64) -> io::Result<Vec<u8>> {
    // Keep a full UTF-8 character of context so tail can detect truncation
    // and skip the first partial line even at a character boundary.
    let count = len.min(REPORT_BYTES + 4);
    file.seek(SeekFrom::Start(len - count))?;
    let mut bytes = Vec::with_capacity(count as usize);
    // Appends after the length check must not extend the read.
    file.take(count).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn read_recent_in(dir: &Path) -> io::Result<Vec<crate::log_redact::LogText>> {
    let mut files = Vec::new();
    for name in [OLD_FILE_NAME, FILE_NAME] {
        let file = match File::open(dir.join(name)) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let len = file.metadata()?.len();
        let bytes = read_suffix(file, len)?;
        let text = String::from_utf8_lossy(&bytes);
        let text = crate::log_redact::tail(&text, REPORT_BYTES as usize);
        files.push(crate::log_redact::LogText {
            name: name.to_owned(),
            text: text.to_owned(),
        });
    }
    Ok(files)
}

/// Whether a file of `len` bytes is moved aside before `incoming` more are
/// written. An empty file always takes the write, however long it is.
fn needs_rotation(len: u64, incoming: usize, max: u64) -> bool {
    len > 0 && len.saturating_add(incoming as u64) > max
}

/// Appends to `app.log` in a folder and moves it to `app.log.old` (replacing
/// the previous one) before it would grow past the limit.
pub struct RotatingLog {
    dir: PathBuf,
    max: u64,
    file: Option<File>,
    len: u64,
}

impl RotatingLog {
    /// Opens (or creates) the log in [`log_dir`].
    pub fn open() -> io::Result<Self> {
        let dir = log_dir().ok_or_else(|| io::Error::other("no log folder on this system"))?;
        Self::open_in(dir, MAX_LOG_BYTES)
    }

    /// Opens (or creates) `app.log` in `dir`, rotating at `max` bytes.
    pub fn open_in(dir: impl Into<PathBuf>, max: u64) -> io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        let mut log = Self {
            dir,
            max,
            file: None,
            len: 0,
        };
        log.reopen()?;
        Ok(log)
    }

    fn reopen(&mut self) -> io::Result<()> {
        let file = crate::private_file::append(&self.dir.join(FILE_NAME))?;
        self.len = file.metadata()?.len();
        self.file = Some(file);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Closed first: Windows does not rename open files. A failed rename
        // keeps appending to the current file; it only grows past the limit.
        self.file = None;
        let _ = std::fs::rename(self.dir.join(FILE_NAME), self.dir.join(OLD_FILE_NAME));
        self.reopen()
    }
}
impl Write for RotatingLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.file.is_none() {
            self.reopen()?;
        } else if needs_rotation(self.len, bytes.len(), self.max) {
            self.rotate()?;
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("the log file is not open"));
        };
        let written = file.write(bytes)?;
        self.len += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn diddy_log_dir_overrides_every_system_and_empty_is_ignored() {
        for os in ["macos", "windows", "linux"] {
            let set = env(&[("DIDDY_LOG_DIR", "/tmp/logs"), ("HOME", "/home/a")]);
            assert_eq!(
                log_dir_for(os, set),
                Some(PathBuf::from("/tmp/logs")),
                "{os}"
            );
            let empty = env(&[("DIDDY_LOG_DIR", ""), ("HOME", "/home/a")]);
            assert_ne!(log_dir_for(os, empty), Some(PathBuf::new()), "{os}");
        }
        assert_eq!(
            log_dir_for("macos", env(&[("DIDDY_LOG_DIR", ""), ("HOME", "/h")])),
            Some(PathBuf::from("/h/Library/Logs/Diddy"))
        );
    }

    #[test]
    fn a_report_reads_the_previous_log_first_and_skips_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_recent_in(dir.path()).unwrap().is_empty());
        std::fs::write(dir.path().join(FILE_NAME), "new\n").unwrap();
        let files = read_recent_in(dir.path()).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "app.log");
        std::fs::write(dir.path().join(OLD_FILE_NAME), "old\n").unwrap();
        let files = read_recent_in(dir.path()).unwrap();
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["app.log.old", "app.log"]);
        assert_eq!(files[0].text, "old\n");
        assert_eq!(files[1].text, "new\n");
        std::fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
        let files = read_recent_in(dir.path()).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, OLD_FILE_NAME);
    }

    #[test]
    fn sparse_log_reads_only_the_suffix_present_before_an_append() {
        let mut file = tempfile::tempfile().unwrap();
        file.seek(SeekFrom::Start(16 * REPORT_BYTES)).unwrap();
        file.write_all(b"last\n").unwrap();
        let len = file.metadata().unwrap().len();
        file.write_all(b"later\n").unwrap();
        let bytes = read_suffix(file, len).unwrap();
        assert_eq!(bytes.len(), REPORT_BYTES as usize + 4);
        assert!(bytes.ends_with(b"last\n"));
    }

    #[test]
    fn oversized_logs_keep_utf8_and_drop_the_first_partial_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        // The cutoff falls inside the four-byte character.
        let rest = "x".repeat(REPORT_BYTES as usize - 2);
        std::fs::write(&path, format!("prefix🌍{rest}")).unwrap();
        assert_eq!(read_recent_in(dir.path()).unwrap()[0].text, rest);
        std::fs::write(&path, format!("{rest}partial\n最新\n")).unwrap();
        assert_eq!(read_recent_in(dir.path()).unwrap()[0].text, "最新\n");
    }

    #[test]
    fn the_folder_matches_the_previous_client() {
        assert_eq!(
            log_dir_for("macos", env(&[("HOME", "/Users/a")])),
            Some(PathBuf::from("/Users/a/Library/Logs/Diddy"))
        );
        assert_eq!(
            log_dir_for(
                "windows",
                env(&[("LOCALAPPDATA", r"C:\Users\a\AppData\Local")])
            ),
            Some(
                Path::new(r"C:\Users\a\AppData\Local")
                    .join("Diddy")
                    .join("Logs")
            )
        );
        assert_eq!(
            log_dir_for("linux", env(&[("HOME", "/home/a")])),
            Some(PathBuf::from("/home/a/.local/state/diddy"))
        );
        assert_eq!(
            log_dir_for(
                "linux",
                env(&[("HOME", "/home/a"), ("XDG_STATE_HOME", "/state")])
            ),
            Some(PathBuf::from("/state/diddy"))
        );
        // An empty XDG variable counts as unset.
        assert_eq!(
            log_dir_for(
                "freebsd",
                env(&[("HOME", "/home/a"), ("XDG_STATE_HOME", "")])
            ),
            Some(PathBuf::from("/home/a/.local/state/diddy"))
        );
    }

    #[test]
    fn no_home_means_no_log_folder() {
        for os in ["macos", "windows", "linux"] {
            assert_eq!(log_dir_for(os, env(&[])), None, "{os}");
        }
    }

    #[test]
    fn rotates_only_when_the_write_would_pass_the_limit() {
        assert!(!needs_rotation(0, 10, 5), "an empty file takes any write");
        assert!(!needs_rotation(3, 2, 5));
        assert!(needs_rotation(3, 3, 5));
        assert!(needs_rotation(u64::MAX, 1, 5));
    }

    #[test]
    fn moves_a_full_log_aside() {
        let dir = std::env::temp_dir().join(format!("diddy-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut log = RotatingLog::open_in(&dir, 10).unwrap();
        log.write_all(b"first\n").unwrap();
        log.write_all(b"second\n").unwrap();
        log.write_all(b"third\n").unwrap();
        log.flush().unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(OLD_FILE_NAME)).unwrap(),
            "second\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(),
            "third\n"
        );
        drop(log);

        // A reopened log continues the current file and counts what it holds.
        let mut log = RotatingLog::open_in(&dir, 10).unwrap();
        log.write_all(b"4\n").unwrap();
        log.write_all(b"fifth\n").unwrap();
        drop(log);
        assert_eq!(
            std::fs::read_to_string(dir.join(OLD_FILE_NAME)).unwrap(),
            "third\n4\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(),
            "fifth\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
