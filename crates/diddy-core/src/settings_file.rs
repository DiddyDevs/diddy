//! The settings file as the app holds it: what it read at start, and what the
//! user has to be told when a change does not reach the disk or the file
//! could not be used.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing::warn;

use crate::private_file::{self, Stored};
use crate::settings::{self, Settings};

#[cfg(test)]
mod spec;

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
#[derive(Clone, Debug, PartialEq, Eq)]
enum Read {
    Fine,
    Unreadable,
    Damaged(PathBuf),
}

/// The settings file of this installation.
#[derive(Debug)]
#[cfg_attr(test, derive(Clone, PartialEq, Eq))]
pub struct SettingsFile {
    path: PathBuf,
    read: Read,
    not_saved: bool,
    /// The user closed the notice; the next failure shows it again.
    dismissed: bool,
}

/// The stored settings, or the defaults where there are none to use.
fn read(path: &Path) -> (Read, Settings) {
    match private_file::read_untold(path, settings::parse) {
        Stored::Found(settings) => (Read::Fine, settings),
        // A first launch.
        Stored::Missing => (Read::Fine, Settings::default()),
        Stored::Damaged(kept) => (Read::Damaged(kept), Settings::default()),
        Stored::Blocked => (Read::Unreadable, Settings::default()),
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

    /// Whether changes may be written to disk. An unreadable file is left as
    /// it is so existing user data is never replaced.
    pub fn can_save(&self) -> bool {
        self.read != Read::Unreadable
    }

    /// Writes `settings` to `path` and logs any failure. Returns whether the
    /// file reached disk.
    pub fn write(path: &Path, settings: &Settings) -> bool {
        settings::save(path, settings)
            .inspect_err(|err| warn!("failed to save settings: {err:#}"))
            .is_ok()
    }

    /// Records the outcome of a save attempt (on or off the UI thread).
    pub fn record_save(&mut self, written: bool) {
        self.not_saved = !written;
        if !written {
            self.dismissed = false;
        }
    }

    /// Writes `settings`, unless the file is one that must not be replaced.
    pub fn save(&mut self, settings: &Settings) {
        let written = self.can_save() && Self::write(&self.path, settings);
        self.record_save(written);
    }

    /// Tries again what failed. A file that could not be read is read again;
    /// the settings it holds are returned and replace the ones in use.
    /// Otherwise `current` is written.
    pub fn retry(&mut self, current: &Settings) -> Option<Settings> {
        if self.can_save() {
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

/// Identifies one scheduled write of the settings file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveTicket {
    /// Revision of the in-memory settings this write carries.
    pub revision: u64,
    /// Strictly increasing per-write sequence number, used by [`WriteGate`] to
    /// reject stale writes that race with a newer synchronous flush or retry.
    pub attempt: u64,
}

/// Result of running a write through [`WriteGate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteOutcome {
    /// The snapshot reached disk, or a synchronous flush confirmed this
    /// revision was already on disk.
    Saved,
    /// Writing failed; the error was logged.
    Failed,
    /// A newer attempt ran before this write acquired the gate, so disk was
    /// left untouched.
    Skipped,
}

/// What the caller should do after a [`SaveQueue`] transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveAction {
    /// Nothing to schedule right now.
    None,
    /// Arm or reset the debounce timer for `token`.
    Debounce(u64),
    /// Start an off-thread write with this ticket immediately.
    Write(SaveTicket),
}

/// Coordinates debounced, single-writer background saves and synchronous
/// flushes so rapid edits coalesce into one disk write, background writes
/// never overlap, and stale completions cannot overwrite newer state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveQueue {
    /// Incremented on every real in-memory edit.
    revision: u64,
    /// Highest revision confirmed to have reached disk.
    persisted_revision: u64,
    /// Incremented whenever a debounce timer is armed or cancelled.
    debounce_token: u64,
    /// Incremented for every write (background or synchronous flush).
    next_attempt: u64,
    /// The single background write currently tracked, if any.
    in_flight: Option<SaveTicket>,
    /// A write became due while another background write was still running:
    /// start the next write as soon as it finishes.
    write_due: bool,
}

impl SaveQueue {
    /// Records an in-memory edit that must eventually reach disk.
    pub fn mark_dirty(&mut self) -> SaveAction {
        self.revision += 1;
        self.debounce_token += 1;
        // Reset the settle window while the user keeps editing (e.g. dragging
        // a slider) rather than flushing mid-drag when an older write ends.
        self.write_due = false;
        SaveAction::Debounce(self.debounce_token)
    }

    /// Whether `token` still matches the active debounce timer.
    pub fn is_current_debounce(&self, token: u64) -> bool {
        token == self.debounce_token
    }

    /// Called when the debounce timer for `token` elapses.
    pub fn timer_fired(&mut self, token: u64) -> SaveAction {
        if token != self.debounce_token || !self.has_pending_changes() {
            return SaveAction::None;
        }
        if self.in_flight.is_some() {
            self.write_due = true;
            return SaveAction::None;
        }
        SaveAction::Write(self.begin_write())
    }

    /// Requests an immediate off-thread save (for instance "Try again" after a
    /// failed write).
    pub fn request_immediate(&mut self) -> SaveAction {
        self.debounce_token += 1;
        if self.in_flight.is_some() {
            self.write_due = true;
            return SaveAction::None;
        }
        SaveAction::Write(self.begin_write())
    }

    /// Applies the completion of an off-thread write.
    ///
    /// Returns `(applied, next_action)` where `applied` is `Some(written)` if
    /// this completion belongs to the current in-flight write and should be
    /// passed to [`SettingsFile::record_save`], or `None` if it was superseded.
    pub fn write_finished(
        &mut self,
        ticket: SaveTicket,
        outcome: WriteOutcome,
    ) -> (Option<bool>, SaveAction) {
        if self.in_flight != Some(ticket) {
            return (None, SaveAction::None);
        }
        self.in_flight = None;
        let applied = match outcome {
            WriteOutcome::Saved => {
                self.persisted_revision = self.persisted_revision.max(ticket.revision);
                Some(true)
            }
            WriteOutcome::Failed => Some(false),
            WriteOutcome::Skipped => None,
        };
        let next = if self.write_due && self.has_pending_changes() {
            self.write_due = false;
            SaveAction::Write(self.begin_write())
        } else {
            self.write_due = false;
            SaveAction::None
        };
        (applied, next)
    }

    /// Prepares a synchronous flush (on app quit or backgrounding).
    /// Returns `None` when disk is already confirmed up to date.
    pub fn prepare_flush(&mut self) -> Option<SaveTicket> {
        self.debounce_token += 1;
        self.write_due = false;
        if !self.has_pending_changes() && self.in_flight.is_none() {
            return None;
        }
        // Any still-running background write is superseded; WriteGate waits
        // for an active disk write to finish and skips any that have not begun.
        self.in_flight = None;
        Some(self.allocate_ticket())
    }

    /// Records the outcome of a synchronous flush prepared by
    /// [`Self::prepare_flush`].
    pub fn finish_flush(&mut self, ticket: SaveTicket, outcome: WriteOutcome) -> Option<bool> {
        match outcome {
            WriteOutcome::Saved => {
                self.persisted_revision = self.persisted_revision.max(ticket.revision);
                Some(true)
            }
            WriteOutcome::Failed => Some(false),
            WriteOutcome::Skipped => None,
        }
    }

    /// Marks the current in-memory state as matching disk (for example after
    /// re-reading a previously unreadable file).
    pub fn reset_persisted(&mut self) {
        self.persisted_revision = self.revision;
        self.debounce_token += 1;
        self.in_flight = None;
        self.write_due = false;
    }

    /// Whether in-memory edits exist that have not yet been confirmed on disk.
    pub fn has_pending_changes(&self) -> bool {
        self.revision > self.persisted_revision
    }

    fn allocate_ticket(&mut self) -> SaveTicket {
        self.next_attempt += 1;
        SaveTicket {
            revision: self.revision,
            attempt: self.next_attempt,
        }
    }

    fn begin_write(&mut self) -> SaveTicket {
        let ticket = self.allocate_ticket();
        self.in_flight = Some(ticket);
        ticket
    }
}

/// Serialization state held inside [`WriteGate`]. Kept separate so the spec
/// can model-check its decisions directly without sharing a mutex across
/// branches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct GateState {
    last_attempt: u64,
    persisted_revision: u64,
}

impl GateState {
    fn run_locked(
        &mut self,
        ticket: SaveTicket,
        skip_if_persisted: bool,
        write_fn: impl FnOnce() -> bool,
    ) -> WriteOutcome {
        if skip_if_persisted && ticket.revision > 0 && self.persisted_revision >= ticket.revision {
            self.last_attempt = self.last_attempt.max(ticket.attempt);
            return WriteOutcome::Saved;
        }
        if ticket.attempt <= self.last_attempt {
            return WriteOutcome::Skipped;
        }
        self.last_attempt = ticket.attempt;
        if write_fn() {
            self.persisted_revision = self.persisted_revision.max(ticket.revision);
            WriteOutcome::Saved
        } else {
            WriteOutcome::Failed
        }
    }
}

/// Serializes disk writes for one settings file across background tasks and
/// synchronous flushes so two writes never overlap and an older snapshot can
/// never overwrite a newer one.
#[derive(Clone, Debug, Default)]
pub struct WriteGate {
    state: Arc<Mutex<GateState>>,
}

impl WriteGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes `settings` for `ticket` under the lock, skipping without touching
    /// disk if a newer attempt already ran.
    pub fn write(&self, path: &Path, settings: &Settings, ticket: SaveTicket) -> WriteOutcome {
        self.run(ticket, false, || SettingsFile::write(path, settings))
    }

    /// Synchronously flushes `settings` for `ticket` under the lock, waiting
    /// for any in-flight write and skipping redundant disk I/O if this revision
    /// is already persisted.
    pub fn flush(&self, path: &Path, settings: &Settings, ticket: SaveTicket) -> WriteOutcome {
        self.run(ticket, true, || SettingsFile::write(path, settings))
    }

    fn run(
        &self,
        ticket: SaveTicket,
        skip_if_persisted: bool,
        write_fn: impl FnOnce() -> bool,
    ) -> WriteOutcome {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.run_locked(ticket, skip_if_persisted, write_fn)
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

    fn with_volume(volume: u8) -> Settings {
        Settings {
            sound_volume: volume,
            ..Settings::default()
        }
    }

    #[test]
    fn rapid_edits_coalesce_into_a_single_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (mut file, _) = SettingsFile::open(path.clone());
        let mut queue = SaveQueue::default();
        let gate = WriteGate::new();

        // Simulate a 200-step slider drag.
        let mut latest_token = 0;
        let mut current = Settings::default();
        for step in 1..=200u16 {
            current.sound_volume = (step % 101) as u8;
            match queue.mark_dirty() {
                SaveAction::Debounce(token) => latest_token = token,
                other => panic!("expected Debounce, got {other:?}"),
            }
        }
        // Stale debounce timers from earlier slider steps do nothing.
        assert_eq!(queue.timer_fired(1), SaveAction::None);
        assert_eq!(queue.timer_fired(latest_token - 1), SaveAction::None);

        // Once the drag settles, exactly one write is issued with the final value.
        let SaveAction::Write(ticket) = queue.timer_fired(latest_token) else {
            panic!("expected Write on latest debounce token");
        };
        assert_eq!(ticket.revision, 200);
        let outcome = gate.write(&path, &current, ticket);
        assert_eq!(outcome, WriteOutcome::Saved);
        let (applied, next) = queue.write_finished(ticket, outcome);
        assert_eq!(applied, Some(true));
        assert_eq!(next, SaveAction::None);
        file.record_save(true);
        assert_eq!(file.problem(), None);
        assert!(!queue.has_pending_changes());
        assert_eq!(queue.prepare_flush(), None);

        let (_, restarted) = SettingsFile::open(path);
        assert_eq!(restarted, current);
    }

    #[test]
    fn slow_disk_serializes_in_flight_write_and_coalesces_follow_up() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut queue = SaveQueue::default();
        let gate = WriteGate::new();

        // First edit starts writing on a slow background thread.
        let SaveAction::Debounce(t1) = queue.mark_dirty() else {
            panic!("expected Debounce");
        };
        let SaveAction::Write(ticket1) = queue.timer_fired(t1) else {
            panic!("expected Write");
        };
        let v1 = with_volume(20);

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let active = Arc::new(AtomicUsize::new(0));
        let max_concurrent = Arc::new(AtomicUsize::new(0));
        let writes = Arc::new(AtomicUsize::new(0));

        let bg = {
            let gate = gate.clone();
            let path = path.clone();
            let entered = entered.clone();
            let release = release.clone();
            let active = active.clone();
            let max_concurrent = max_concurrent.clone();
            let writes = writes.clone();
            std::thread::spawn(move || {
                gate.run(ticket1, false, || {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_concurrent.fetch_max(now, Ordering::SeqCst);
                    entered.wait();
                    release.wait();
                    let ok = SettingsFile::write(&path, &v1);
                    writes.fetch_add(1, Ordering::SeqCst);
                    active.fetch_sub(1, Ordering::SeqCst);
                    ok
                })
            })
        };

        // Wait until write 1 is actively blocked inside the slow disk write.
        entered.wait();

        // While write 1 is blocked, 50 rapid slider edits arrive and settle.
        let mut token = 0;
        for step in 1..=50u8 {
            let SaveAction::Debounce(t) = queue.mark_dirty() else {
                panic!("expected Debounce");
            };
            token = t;
            let _ = step;
        }
        // Debounce elapses while write 1 is still running: must NOT start a
        // concurrent write; queues a single follow-up instead.
        assert_eq!(queue.timer_fired(token), SaveAction::None);

        // Unblock write 1 and wait for it to finish.
        release.wait();
        let outcome1 = bg.join().unwrap();
        assert_eq!(outcome1, WriteOutcome::Saved);

        let (applied, next) = queue.write_finished(ticket1, outcome1);
        assert_eq!(applied, Some(true));
        let SaveAction::Write(ticket2) = next else {
            panic!("expected single follow-up Write, got {next:?}");
        };
        assert_eq!(ticket2.revision, 51);

        let final_settings = with_volume(85);
        let outcome2 = gate.write(&path, &final_settings, ticket2);
        assert_eq!(outcome2, WriteOutcome::Saved);
        assert_eq!(
            queue.write_finished(ticket2, outcome2),
            (Some(true), SaveAction::None)
        );

        assert_eq!(max_concurrent.load(Ordering::SeqCst), 1);
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        let (_, restarted) = SettingsFile::open(path);
        assert_eq!(restarted, final_settings);
    }

    #[test]
    fn quit_flush_persists_latest_value_and_prevents_stale_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (mut file, _) = SettingsFile::open(path.clone());
        let mut queue = SaveQueue::default();
        let gate = WriteGate::new();

        // Edit 1 starts a background write that has not acquired the gate yet.
        let SaveAction::Debounce(t1) = queue.mark_dirty() else {
            panic!("expected Debounce");
        };
        let SaveAction::Write(stale_ticket) = queue.timer_fired(t1) else {
            panic!("expected Write");
        };
        let old_settings = with_volume(15);

        // Edit 2 arrives and the user immediately quits before the debounce
        // fires or stale_ticket reaches disk.
        let _ = queue.mark_dirty();
        let new_settings = with_volume(90);
        let flush_ticket = queue.prepare_flush().expect("pending edit must flush");
        let flush_outcome = gate.flush(&path, &new_settings, flush_ticket);
        assert_eq!(flush_outcome, WriteOutcome::Saved);
        assert_eq!(queue.finish_flush(flush_ticket, flush_outcome), Some(true));
        file.record_save(true);

        // Now the delayed background task finally runs: WriteGate must reject it
        // so it cannot clobber `new_settings` with `old_settings`.
        let stale_outcome = gate.write(&path, &old_settings, stale_ticket);
        assert_eq!(stale_outcome, WriteOutcome::Skipped);
        assert_eq!(
            queue.write_finished(stale_ticket, stale_outcome),
            (None, SaveAction::None)
        );

        let (_, restarted) = SettingsFile::open(path);
        assert_eq!(restarted, new_settings);
        assert_eq!(file.problem(), None);
    }

    #[test]
    fn quit_flush_waits_for_active_write_and_skips_redundant_io_when_up_to_date() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut queue = SaveQueue::default();
        let gate = WriteGate::new();

        let SaveAction::Debounce(t1) = queue.mark_dirty() else {
            panic!("expected Debounce");
        };
        let SaveAction::Write(bg_ticket) = queue.timer_fired(t1) else {
            panic!("expected Write");
        };
        let settings = with_volume(65);

        let entered = Arc::new(Barrier::new(2));
        let bg = {
            let gate = gate.clone();
            let path = path.clone();
            let settings = settings.clone();
            let entered = entered.clone();
            std::thread::spawn(move || {
                gate.run(bg_ticket, false, || {
                    entered.wait();
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    SettingsFile::write(&path, &settings)
                })
            })
        };

        entered.wait();
        // Quit arrives while bg_ticket is mid-write for the exact same revision.
        let flush_ticket = queue
            .prepare_flush()
            .expect("in-flight write must synchronize");
        let flush_writes = AtomicUsize::new(0);
        let outcome = gate.run(flush_ticket, true, || {
            flush_writes.fetch_add(1, Ordering::SeqCst);
            SettingsFile::write(&path, &settings)
        });
        assert_eq!(outcome, WriteOutcome::Saved);
        assert_eq!(flush_writes.load(Ordering::SeqCst), 0);
        assert_eq!(bg.join().unwrap(), WriteOutcome::Saved);

        let (_, restarted) = SettingsFile::open(path);
        assert_eq!(restarted, settings);
    }

    #[test]
    fn failed_background_write_surfaces_not_saved_and_retry_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (mut file, _) = SettingsFile::open(path.clone());
        let mut queue = SaveQueue::default();
        let gate = WriteGate::new();

        // A directory in the file's place makes writes fail (works as root too).
        std::fs::create_dir_all(path.join("blocker")).unwrap();

        let edited = with_volume(42);
        let SaveAction::Debounce(t1) = queue.mark_dirty() else {
            panic!("expected Debounce");
        };
        let SaveAction::Write(ticket1) = queue.timer_fired(t1) else {
            panic!("expected Write");
        };
        let outcome1 = gate.write(&path, &edited, ticket1);
        assert_eq!(outcome1, WriteOutcome::Failed);
        let (applied, next) = queue.write_finished(ticket1, outcome1);
        assert_eq!(applied, Some(false));
        assert_eq!(next, SaveAction::None);
        file.record_save(false);
        assert_eq!(file.problem(), Some(SettingsProblem::NotSaved));

        // Dismiss hides the banner until the next failure.
        file.dismiss();
        assert_eq!(file.problem(), None);

        // Next edit also fails -> notice returns.
        let edited2 = with_volume(55);
        let SaveAction::Debounce(t2) = queue.mark_dirty() else {
            panic!("expected Debounce");
        };
        let SaveAction::Write(ticket2) = queue.timer_fired(t2) else {
            panic!("expected Write");
        };
        let outcome2 = gate.write(&path, &edited2, ticket2);
        assert_eq!(outcome2, WriteOutcome::Failed);
        let (applied, _) = queue.write_finished(ticket2, outcome2);
        assert_eq!(applied, Some(false));
        file.record_save(false);
        assert_eq!(file.problem(), Some(SettingsProblem::NotSaved));

        // Directory becomes writable again -> immediate retry succeeds.
        std::fs::remove_dir_all(&path).unwrap();
        let SaveAction::Write(retry_ticket) = queue.request_immediate() else {
            panic!("expected immediate Write on retry");
        };
        let retry_outcome = gate.write(&path, &edited2, retry_ticket);
        assert_eq!(retry_outcome, WriteOutcome::Saved);
        let (applied, next) = queue.write_finished(retry_ticket, retry_outcome);
        assert_eq!(applied, Some(true));
        assert_eq!(next, SaveAction::None);
        file.record_save(true);
        assert_eq!(file.problem(), None);
        assert!(!queue.has_pending_changes());

        let (_, restarted) = SettingsFile::open(path);
        assert_eq!(restarted, edited2);
    }

    #[test]
    fn stale_background_completion_cannot_clear_later_flush_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (mut file, _) = SettingsFile::open(path.clone());
        let mut queue = SaveQueue::default();
        let gate = WriteGate::new();

        // Edit 1 writes to disk and succeeds, but UI callback has not arrived yet.
        let SaveAction::Debounce(t1) = queue.mark_dirty() else {
            panic!("expected Debounce");
        };
        let SaveAction::Write(ticket1) = queue.timer_fired(t1) else {
            panic!("expected Write");
        };
        let outcome1 = gate.write(&path, &with_volume(30), ticket1);
        assert_eq!(outcome1, WriteOutcome::Saved);

        // Edit 2 happens, disk fails, and flush fails.
        let _ = queue.mark_dirty();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(path.join("blocker")).unwrap();
        let flush_ticket = queue.prepare_flush().unwrap();
        let flush_outcome = gate.flush(&path, &with_volume(70), flush_ticket);
        assert_eq!(flush_outcome, WriteOutcome::Failed);
        assert_eq!(queue.finish_flush(flush_ticket, flush_outcome), Some(false));
        file.record_save(false);
        assert_eq!(file.problem(), Some(SettingsProblem::NotSaved));

        // Late completion from ticket1 must be ignored and leave NotSaved intact.
        assert_eq!(
            queue.write_finished(ticket1, outcome1),
            (None, SaveAction::None)
        );
        assert_eq!(file.problem(), Some(SettingsProblem::NotSaved));
        assert!(queue.has_pending_changes());
    }
}
