//! The settings file as the app holds it: what it read at start, and what the
//! user has to be told when a change does not reach the disk or the file
//! could not be used.

use std::path::{Path, PathBuf};

use tracing::warn;

use crate::settings::{self, Settings};

/// What the user has to know about the settings file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsProblem {
    /// The last change could not be written: it lasts until Diddy closes.
    NotSaved,
    /// The file could not be read (or a damaged one not copied). The defaults
    /// are in use and nothing is written, so that the file stays as it is.
    Unreadable,
    /// The file is not valid settings. The defaults are in use and the
    /// original was copied to `kept`.
    Damaged { kept: PathBuf },
}

/// What reading the file at start came to.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    Fine,
    Unreadable,
    Damaged(PathBuf),
}

/// The settings file of this installation.
#[derive(Debug)]
pub struct SettingsFile {
    path: PathBuf,
    read: Read,
    not_saved: bool,
    /// The user closed the notice; the next failure shows it again.
    dismissed: bool,
}

/// The stored settings, or the defaults where there are none to use.
fn read(path: &Path) -> (Read, Settings) {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        // A first launch.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (Read::Fine, Settings::default());
        }
        Err(err) => {
            warn!("reading the settings failed: {err}");
            return (Read::Unreadable, Settings::default());
        }
    };
    match settings::parse(&bytes) {
        Ok(settings) => (Read::Fine, settings),
        Err(err) => {
            warn!("the settings file is damaged: {err:#}");
            let read = match crate::private_file::keep_copy(path, &bytes) {
                Ok(kept) => Read::Damaged(kept),
                Err(err) => {
                    warn!("copying the damaged settings file failed: {err}");
                    Read::Unreadable
                }
            };
            (read, Settings::default())
        }
    }
}

impl SettingsFile {
    /// Reads `path`. A missing file is a first launch and no problem.
    pub fn open(path: PathBuf) -> (Self, Settings) {
        let (read, settings) = read(&path);
        let file = Self {
            path,
            read,
            not_saved: false,
            dismissed: false,
        };
        (file, settings)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes `settings`, unless the file is one that must not be replaced.
    pub fn save(&mut self, settings: &Settings) {
        let written = self.read != Read::Unreadable
            && settings::save(&self.path, settings)
                .inspect_err(|err| warn!("failed to save settings: {err:#}"))
                .is_ok();
        self.not_saved = !written;
        if !written {
            self.dismissed = false;
        }
    }

    /// Tries again what failed. A file that could not be read is read again;
    /// the settings it holds are returned and replace the ones in use.
    /// Otherwise `current` is written.
    pub fn retry(&mut self, current: &Settings) -> Option<Settings> {
        if self.read != Read::Unreadable {
            self.save(current);
            return None;
        }
        let (read, stored) = read(&self.path);
        self.dismissed = false;
        if read == Read::Unreadable {
            return None;
        }
        self.read = read;
        self.not_saved = false;
        Some(stored)
    }

    /// Hides the notice until something fails again.
    pub fn dismiss(&mut self) {
        self.dismissed = true;
    }

    /// What to tell the user now.
    pub fn problem(&self) -> Option<SettingsProblem> {
        if self.dismissed {
            return None;
        }
        match &self.read {
            Read::Unreadable => Some(SettingsProblem::Unreadable),
            _ if self.not_saved => Some(SettingsProblem::NotSaved),
            Read::Damaged(kept) => Some(SettingsProblem::Damaged { kept: kept.clone() }),
            Read::Fine => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed() -> Settings {
        Settings {
            hour24_clock: !Settings::default().hour24_clock,
            ..Settings::default()
        }
    }

    #[test]
    fn a_first_launch_is_no_problem() {
        let dir = tempfile::tempdir().unwrap();
        let (mut file, loaded) = SettingsFile::open(dir.path().join("settings.json"));
        assert_eq!(loaded, Settings::default());
        assert_eq!(file.problem(), None);
        file.save(&changed());
        assert_eq!(file.problem(), None);
        let (_, restarted) = SettingsFile::open(file.path().to_owned());
        assert_eq!(restarted, changed());
    }

    #[test]
    fn a_failed_write_is_told_and_a_retry_saves_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (mut file, loaded) = SettingsFile::open(path.clone());
        // A directory where the file belongs makes every write fail.
        std::fs::create_dir_all(path.join("blocker")).unwrap();

        file.save(&changed());
        assert_eq!(file.problem(), Some(SettingsProblem::NotSaved));
        assert_eq!(file.retry(&changed()), None);
        assert_eq!(file.problem(), Some(SettingsProblem::NotSaved));
        file.dismiss();
        assert_eq!(file.problem(), None);
        // The next failure is told again.
        file.save(&changed());
        assert_eq!(file.problem(), Some(SettingsProblem::NotSaved));

        std::fs::remove_dir_all(&path).unwrap();
        assert_eq!(file.retry(&changed()), None);
        assert_eq!(file.problem(), None);
        let (_, restarted) = SettingsFile::open(path);
        assert_ne!(restarted, loaded);
        assert_eq!(restarted, changed());
    }

    #[test]
    fn a_damaged_file_is_told_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ not json").unwrap();

        let (file, loaded) = SettingsFile::open(path.clone());
        assert_eq!(loaded, Settings::default());
        let kept = dir.path().join("settings.json.unreadable");
        assert_eq!(
            file.problem(),
            Some(SettingsProblem::Damaged { kept: kept.clone() })
        );
        // Another start without a change: still told, no second copy.
        let (mut file, _) = SettingsFile::open(path.clone());
        assert_eq!(
            file.problem(),
            Some(SettingsProblem::Damaged { kept: kept.clone() })
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);

        file.save(&changed());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{ not json");
        let (file, restarted) = SettingsFile::open(path);
        assert_eq!(restarted, changed());
        assert_eq!(file.problem(), None);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        // Reading a directory fails with something other than "not found".
        std::fs::create_dir(&path).unwrap();

        let (mut file, loaded) = SettingsFile::open(path.clone());
        assert_eq!(loaded, Settings::default());
        assert_eq!(file.problem(), Some(SettingsProblem::Unreadable));
        file.save(&changed());
        assert_eq!(file.problem(), Some(SettingsProblem::Unreadable));
        assert!(path.is_dir());
        assert_eq!(file.retry(&loaded), None);

        // Readable again: what it holds comes back.
        std::fs::remove_dir(&path).unwrap();
        settings::save(&path, &changed()).unwrap();
        assert_eq!(file.retry(&loaded), Some(changed()));
        assert_eq!(file.problem(), None);
    }
}
