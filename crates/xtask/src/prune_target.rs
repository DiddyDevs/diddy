//! `cargo xtask prune-target [--dry-run]`: deletes the build units of the target directory that
//! no build has used since the last call. Linux only.
//!
//! Worktrees share one target directory, and Cargo never deletes a build it no longer needs, so
//! it grows until the disk is full. `cargo clean -p` also throws away what is still needed.
//!
//! This is mark and sweep on access times. Every build reads the fingerprint hash of each of its
//! units, fresh ones too: `<profile>/build/<package>/<16 hex digits>/fingerprint/<name>`, the
//! file next to `<name>.json`. A call sets the access time of those files to [`mark`] and notes
//! when in [`RECORD`]. A later one deletes the units where the mark is still there. With
//! `relatime`, the Linux default, the next read replaces it, as it is older than the
//! modification time. Only access times change: Cargo compares modification times.

use std::fs::{self, File, FileTimes, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::caches::gigabytes;

/// How old the last marking must be before anything is deleted, so that one worktree does not
/// remove what another one needs again soon.
const MINIMUM_AGE: Duration = Duration::from_secs(12 * 3600);

/// The file in the target directory with the time of the last marking, in Unix seconds.
const RECORD: &str = ".prune-target";

/// The files Cargo locks in a profile directory while it builds there.
const LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

/// The access time that marks a hash file as not read: 2000-01-01T00:00:00Z.
fn mark() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(946_684_800)
}

/// What to do with one unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Leave it as it is.
    Keep,
    /// Keep it, and mark its hash files.
    Mark,
    /// No build used it since the last marking.
    Delete,
}

/// The verdict on a unit whose hash files were last read at `accessed`. `marked` says whether
/// there was a marking before, without which even the mark tells nothing.
pub fn verdict(accessed: &[SystemTime], marked: bool) -> Verdict {
    // Without a hash (a build that failed) there is nothing to mark, so nothing tells whether
    // the unit is in use.
    if accessed.is_empty() {
        Verdict::Keep
    } else if marked && accessed.iter().all(|&accessed| accessed == mark()) {
        Verdict::Delete
    } else {
        Verdict::Mark
    }
}

/// How long until units marked at `marked_at` may be deleted, or None when they may be now.
fn wait(marked_at: SystemTime, now: SystemTime) -> Option<Duration> {
    // A marking in the future (the clock was set back) is as young as can be.
    let age = now.duration_since(marked_at).unwrap_or_default();
    MINIMUM_AGE.checked_sub(age).filter(|left| !left.is_zero())
}

/// What a run did, or with `--dry-run` would do, in one profile directory.
#[derive(Debug, Default, PartialEq, Eq)]
struct Profile {
    /// Its path below the target directory.
    name: String,
    /// A build holds its lock, so it was left alone.
    busy: bool,
    units: usize,
    deleted: usize,
    bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The last marking is too young: nothing changed.
    Wait(Duration),
    Done {
        /// There was no marking before this run, so nothing could be deleted.
        first: bool,
        profiles: Vec<Profile>,
    },
}

/// A build unit and its hash files.
struct Unit {
    path: PathBuf,
    hashes: Vec<PathBuf>,
}

/// The directories in `dir`, sorted. Symlinks are not followed, so none is among them.
fn directories(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// Whether `path` is itself a directory or a file of this kind, not a symlink to one.
fn is_real(path: &Path, kind: fn(&fs::Metadata) -> bool) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| kind(&metadata))
}

/// The profile directories of `target`: `<profile>` and `<triple>/<profile>`, each with `build`.
fn profiles(target: &Path) -> Result<Vec<PathBuf>> {
    let has_build = |dir: &Path| is_real(&dir.join("build"), fs::Metadata::is_dir);
    let mut found = Vec::new();
    for dir in directories(target)? {
        if has_build(&dir) {
            found.push(dir);
        } else {
            found.extend(directories(&dir)?.into_iter().filter(|dir| has_build(dir)));
        }
    }
    Ok(found)
}

/// The units of a profile directory: `build/<package>/<16 hex digits>` with a `fingerprint`
/// directory. Nothing else is ever deleted.
fn units(profile: &Path) -> Result<Vec<Unit>> {
    let is_hash = |dir: &Path| {
        dir.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.len() == 16 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
    };
    let mut units = Vec::new();
    for package in directories(&profile.join("build"))? {
        for path in directories(&package)?
            .into_iter()
            .filter(|dir| is_hash(dir))
        {
            let fingerprint = path.join("fingerprint");
            if !is_real(&fingerprint, fs::Metadata::is_dir) {
                continue;
            }
            let mut hashes = Vec::new();
            for entry in fs::read_dir(&fingerprint)? {
                let json = entry?.path();
                if json
                    .extension()
                    .is_some_and(|extension| extension == "json")
                {
                    let hash = json.with_extension("");
                    if is_real(&hash, fs::Metadata::is_file) {
                        hashes.push(hash);
                    }
                }
            }
            units.push(Unit { path, hashes });
        }
    }
    Ok(units)
}

// A concurrent fork can keep a descriptor open until exec. Release the lock
// when pruning ends even if that descriptor outlives our copy.
struct ProfileLock(File);

impl Drop for ProfileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// The locks of a profile directory.
enum Locks {
    /// Cargo never built there.
    None,
    Busy,
    /// Held until dropped.
    Held(Vec<ProfileLock>),
}

/// Takes Cargo's locks of a profile directory, without waiting for a build that has one.
fn lock(profile: &Path) -> Result<Locks> {
    let mut held = Vec::new();
    for name in LOCKS {
        let path = profile.join(name);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot open {}", path.display()));
            }
        };
        match file.try_lock() {
            Ok(()) => held.push(ProfileLock(file)),
            Err(TryLockError::WouldBlock) => return Ok(Locks::Busy),
            Err(TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("cannot lock {}", path.display()));
            }
        }
    }
    Ok(if held.is_empty() {
        Locks::None
    } else {
        Locks::Held(held)
    })
}

/// Sets the access time and leaves the modification time, which Cargo compares.
fn set_accessed(path: &Path, time: SystemTime) -> io::Result<()> {
    File::options()
        .write(true)
        .open(path)?
        .set_times(FileTimes::new().set_accessed(time))
}

fn accessed(path: &Path) -> io::Result<SystemTime> {
    fs::symlink_metadata(path)?.accessed()
}

/// The size of the files in `dir`, symlinks not followed.
fn size(dir: &Path) -> io::Result<u64> {
    let mut bytes = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // Of the link itself, for a symlink.
        let metadata = entry.metadata()?;
        bytes += if metadata.is_dir() {
            size(&entry.path())?
        } else {
            metadata.len()
        };
    }
    Ok(bytes)
}

fn delete(unit: &Unit) -> Result<()> {
    let context = || format!("cannot delete {}", unit.path.display());
    // The hashes first: should this be interrupted, Cargo builds the unit again.
    for hash in &unit.hashes {
        fs::remove_file(hash).with_context(context)?;
    }
    fs::remove_dir_all(&unit.path).with_context(context)
}

fn last_marking(target: &Path) -> Option<SystemTime> {
    let seconds = fs::read_to_string(target.join(RECORD)).ok()?;
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds.trim().parse().ok()?))
}

/// Deletes the units of `target` that nothing used since the last marking, and marks the rest.
/// With `dry_run` it changes nothing.
fn prune(target: &Path, now: SystemTime, dry_run: bool) -> Result<Outcome> {
    let marked_at = last_marking(target);
    if let Some(left) = marked_at.and_then(|marked_at| wait(marked_at, now)) {
        return Ok(Outcome::Wait(left));
    }

    // All locks before the first change, and held to the end.
    let mut locked = Vec::new();
    let mut report = Vec::new();
    for path in profiles(target)? {
        let name = path.strip_prefix(target).unwrap_or(&path);
        let profile = Profile {
            name: name.display().to_string(),
            ..Profile::default()
        };
        match lock(&path)? {
            Locks::None => {}
            Locks::Busy => report.push(Profile {
                busy: true,
                ..profile
            }),
            Locks::Held(files) => locked.push((path, profile, files)),
        }
    }

    // Deleting comes first: on a full disk the record below needs the room.
    let mut to_mark = Vec::new();
    let any_locked = !locked.is_empty();
    let mut held = Vec::new();
    for (path, mut profile, files) in locked {
        held.push(files);
        for unit in units(&path)? {
            profile.units += 1;
            let read_at = unit
                .hashes
                .iter()
                .map(|hash| accessed(hash))
                .collect::<io::Result<Vec<_>>>()?;
            match verdict(&read_at, marked_at.is_some()) {
                Verdict::Keep => {}
                Verdict::Mark => to_mark.extend(unit.hashes),
                Verdict::Delete => {
                    profile.deleted += 1;
                    profile.bytes += size(&unit.path)?;
                    if !dry_run {
                        delete(&unit)?;
                    }
                }
            }
        }
        report.push(profile);
    }

    if !dry_run && any_locked {
        // Before marking: with a marking newer than the record, the next run could delete what
        // was marked a moment ago.
        let seconds = now.duration_since(UNIX_EPOCH)?.as_secs();
        fs::write(target.join(RECORD), format!("{seconds}\n"))
            .context("cannot record the marking")?;
        for hash in to_mark {
            set_accessed(&hash, mark())
                .with_context(|| format!("cannot mark {}", hash.display()))?;
        }
    }

    report.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Outcome::Done {
        first: marked_at.is_none(),
        profiles: report,
    })
}

/// Whether reading a file of `target` replaces an old access time, which a `noatime` mount does
/// not. Tried on the record, so that a full disk does not stop the run that would free it.
fn reads_update_access_times(target: &Path) -> Result<bool> {
    let record = target.join(RECORD);
    if !record.exists() {
        // Not a time, so it counts as no marking.
        fs::write(&record, "never\n")
            .with_context(|| format!("cannot write {}", record.display()))?;
    }
    set_accessed(&record, mark())?;
    fs::read(&record)?;
    Ok(fs::metadata(&record)?.accessed()? != mark())
}

/// `11 h 05 min`, rounded up to the minute.
fn hours_and_minutes(duration: Duration) -> String {
    let minutes = duration.as_secs().div_ceil(60);
    format!("{} h {:02} min", minutes / 60, minutes % 60)
}

pub fn run(root: &Path, dry_run: bool) -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!(
            "cargo xtask prune-target works on Linux only: it relies on how Linux updates access \
             times, and macOS and Windows do that differently."
        );
    }
    let target = crate::target_dir::find(root)?;
    if !target.is_dir() {
        println!("Nothing to prune: there is no {}.", target.display());
        return Ok(());
    }
    if !dry_run && !reads_update_access_times(&target)? {
        bail!(
            "Nothing deleted: reading a file in {} does not update its access time (mounted \
             noatime?), so there is no telling which builds are in use.",
            target.display()
        );
    }

    let (first, profiles) = match prune(&target, SystemTime::now(), dry_run)? {
        Outcome::Wait(left) => {
            println!(
                "Nothing deleted: the units were marked less than {} h ago. Run this again in {}.",
                MINIMUM_AGE.as_secs() / 3600,
                hours_and_minutes(left)
            );
            return Ok(());
        }
        Outcome::Done { first, profiles } => (first, profiles),
    };
    let deleted = if dry_run { "would delete" } else { "deleted" };
    for profile in &profiles {
        if profile.busy {
            println!("{}: skipped, a build is running there.", profile.name);
        } else {
            println!(
                "{}: {deleted} {} of {} units, {}.",
                profile.name,
                profile.deleted,
                profile.units,
                gigabytes(profile.bytes)
            );
        }
    }
    let units: usize = profiles.iter().map(|profile| profile.deleted).sum();
    let bytes = profiles.iter().map(|profile| profile.bytes).sum();
    println!(
        "In {}: {deleted} {units} units, {}.",
        target.display(),
        gigabytes(bytes)
    );
    if first {
        println!(
            "No marking yet. {} at least {} h later deletes what no build used in between.",
            if dry_run {
                "A run without --dry-run marks the units, and one"
            } else {
                "The units are marked now; a run"
            },
            MINIMUM_AGE.as_secs() / 3600
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn a_unit_still_marked_is_deleted() {
        assert_eq!(verdict(&[mark()], true), Verdict::Delete);
        assert_eq!(verdict(&[mark(), mark()], true), Verdict::Delete);
    }

    #[test]
    fn a_unit_read_since_is_marked_again() {
        let read = at(1_200_000_000);
        assert_eq!(verdict(&[read], true), Verdict::Mark);
        assert_eq!(verdict(&[mark(), read], true), Verdict::Mark);
    }

    #[test]
    fn nothing_is_deleted_without_a_marking_or_a_hash() {
        assert_eq!(verdict(&[mark()], false), Verdict::Mark);
        assert_eq!(verdict(&[], true), Verdict::Keep);
    }

    #[test]
    fn waits_until_the_marking_is_old_enough() {
        let marked_at = at(1_000_000_000);
        assert_eq!(wait(marked_at, marked_at), Some(MINIMUM_AGE));
        assert_eq!(wait(marked_at, marked_at + 11 * HOUR), Some(HOUR));
        assert_eq!(wait(marked_at, marked_at + MINIMUM_AGE), None);
        assert_eq!(wait(marked_at, marked_at + 100 * HOUR), None);
        // The clock was set back.
        assert_eq!(wait(marked_at, marked_at - HOUR), Some(MINIMUM_AGE));
    }

    #[test]
    fn says_how_long_to_wait() {
        assert_eq!(hours_and_minutes(MINIMUM_AGE), "12 h 00 min");
        assert_eq!(hours_and_minutes(Duration::from_secs(3601)), "1 h 01 min");
        assert_eq!(hours_and_minutes(Duration::from_secs(1)), "0 h 01 min");
    }

    /// An empty directory for one test.
    fn temporary(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("diddy-prune-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A unit as Cargo lays one out, at `path`. Returns its hash file.
    fn unit(path: &Path) -> PathBuf {
        let fingerprint = path.join("fingerprint");
        fs::create_dir_all(&fingerprint).unwrap();
        fs::create_dir_all(path.join("out")).unwrap();
        for file in [
            "lib-a",
            "lib-a.json",
            "dep-lib-a",
            "output-lib-a",
            "invoked.timestamp",
        ] {
            fs::write(fingerprint.join(file), "0123456789abcdef").unwrap();
        }
        fs::write(path.join("out/liba.rlib"), [0; 1000]).unwrap();
        fingerprint.join("lib-a")
    }

    /// A profile directory with its lock files.
    fn profile(path: &Path) {
        fs::create_dir_all(path.join("build")).unwrap();
        for lock in LOCKS {
            fs::write(path.join(lock), "").unwrap();
        }
    }

    fn done(outcome: Outcome) -> Vec<Profile> {
        match outcome {
            Outcome::Done { profiles, .. } => profiles,
            Outcome::Wait(_) => panic!("{outcome:?}"),
        }
    }

    fn counts(profiles: &[Profile]) -> Vec<(&str, usize, usize)> {
        profiles
            .iter()
            .map(|profile| (profile.name.as_str(), profile.units, profile.deleted))
            .collect()
    }

    #[test]
    fn deletes_what_nothing_read_since_the_marking() {
        let target = temporary("sweep");
        profile(&target.join("ci"));
        profile(&target.join("triple/ci"));
        let used = unit(&target.join("ci/build/a/00000000000000aa"));
        let unused = unit(&target.join("ci/build/a/00000000000000bb"));
        let crossed = unit(&target.join("triple/ci/build/b/00000000000000cc"));
        let modified = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
        let read_at = |path: &Path| accessed(path).unwrap();
        let written = modified(&unused);
        let dep = read_at(&unused.with_file_name("dep-lib-a"));
        let now = SystemTime::now();

        let triple = Path::new("triple").join("ci").display().to_string();
        let first = done(prune(&target, now, false).unwrap());
        assert_eq!(counts(&first), [("ci", 2, 0), (triple.as_str(), 1, 0)]);
        for hash in [&used, &unused, &crossed] {
            assert_eq!(read_at(hash), mark());
        }
        assert_eq!(modified(&unused), written);
        assert_eq!(read_at(&unused.with_file_name("dep-lib-a")), dep);

        // Too young: nothing happens.
        assert!(matches!(
            prune(&target, now + HOUR, false).unwrap(),
            Outcome::Wait(_)
        ));

        // As a build does.
        set_accessed(&used, SystemTime::now()).unwrap();
        let record = fs::read(target.join(RECORD)).unwrap();

        let dry = done(prune(&target, now + 13 * HOUR, true).unwrap());
        assert_eq!(dry.iter().map(|profile| profile.deleted).sum::<usize>(), 2);
        assert!(dry.iter().all(|profile| profile.bytes > 1000));
        assert!(unused.exists() && crossed.exists());
        assert_eq!(read_at(&unused), mark());
        assert_ne!(read_at(&used), mark());
        assert_eq!(fs::read(target.join(RECORD)).unwrap(), record);

        let swept = done(prune(&target, now + 13 * HOUR, false).unwrap());
        assert_eq!(swept, dry);
        assert!(used.exists());
        assert_eq!(read_at(&used), mark());
        assert!(!target.join("ci/build/a/00000000000000bb").exists());
        assert!(!target.join("triple/ci/build/b/00000000000000cc").exists());
        assert_ne!(fs::read(target.join(RECORD)).unwrap(), record);
        fs::remove_dir_all(&target).unwrap();
    }

    /// Marked long ago and not read since: a sweep deletes the unit at `path` if it is one.
    fn stale(target: &Path, path: &str) -> PathBuf {
        let hash = unit(&target.join(path));
        set_accessed(&hash, mark()).unwrap();
        hash
    }

    /// A sweep of `target` a day after a marking.
    fn sweep(target: &Path) -> Vec<Profile> {
        let now = SystemTime::now();
        let marked_at = now.duration_since(UNIX_EPOCH).unwrap().as_secs();
        fs::write(target.join(RECORD), marked_at.to_string()).unwrap();
        done(prune(target, now + 24 * HOUR, false).unwrap())
    }

    #[test]
    fn leaves_everything_else_alone() {
        let target = temporary("foreign");
        profile(&target.join("ci"));
        let kept = [
            // Not 16 lowercase hex digits.
            "ci/build/a/000000000000000",
            "ci/build/a/000000000000000g",
            "ci/build/a/00000000000000AA",
            // Not below build/<package>.
            "ci/build/00000000000000aa",
            "ci/incremental/a/00000000000000aa",
            "ci/00000000000000aa",
            // Cargo never built in these: no lock, or too deep.
            "other/build/a/00000000000000aa",
            "a/b/ci/build/a/00000000000000aa",
        ]
        .map(|path| stale(&target, path));
        let bare = target.join("ci/build/a/00000000000000bb/out/liba.rlib");
        fs::create_dir_all(bare.parent().unwrap()).unwrap();
        fs::write(&bare, "no fingerprint").unwrap();
        let unhashed = stale(&target, "ci/build/a/00000000000000cc");
        fs::remove_file(&unhashed).unwrap();

        let report = sweep(&target);
        assert_eq!(counts(&report), [("ci", 1, 0)]);
        assert!(kept.iter().all(|hash| hash.exists()));
        assert!(bare.exists());
        assert!(unhashed.with_file_name("dep-lib-a").exists());
        fs::remove_dir_all(&target).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn follows_no_symlink() {
        use std::os::unix::fs::symlink;

        let target = temporary("symlink");
        let outside = temporary("symlink-outside");
        profile(&target.join("ci"));
        profile(&outside.join("ci"));
        let hashes = [
            stale(&outside, "ci/build/a/00000000000000aa"),
            stale(&outside, "unit"),
        ];
        let package = target.join("ci/build/b");
        fs::create_dir_all(&package).unwrap();
        // A profile, a package and a unit that are links.
        symlink(outside.join("ci"), target.join("linked")).unwrap();
        symlink(outside.join("ci/build/a"), target.join("ci/build/a")).unwrap();
        symlink(outside.join("unit"), package.join("00000000000000bb")).unwrap();
        // A unit of our own with a link inside, which goes without what it points at.
        let own = stale(&target, "ci/build/b/00000000000000cc");
        let inside = target.join("ci/build/b/00000000000000cc/out/link");
        symlink(&outside, inside).unwrap();

        let report = sweep(&target);
        assert_eq!(counts(&report), [("ci", 1, 1)]);
        assert!(!own.exists());
        assert!(hashes.iter().all(|hash| hash.exists()));
        fs::remove_dir_all(&target).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_duplicate_descriptor_does_not_keep_the_profile_busy() {
        let target = temporary("duplicate");
        profile(&target);
        let Locks::Held(files) = lock(&target).unwrap() else {
            panic!("expected to lock the profile");
        };
        // Like a child process between fork and exec.
        let duplicate = files[0].0.try_clone().unwrap();
        drop(files);
        assert!(matches!(lock(&target).unwrap(), Locks::Held(_)));
        drop(duplicate);
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn skips_a_profile_with_a_build_running() {
        let target = temporary("locked");
        profile(&target.join("busy"));
        profile(&target.join("ci"));
        let locked = stale(&target, "busy/build/a/00000000000000aa");
        let free = stale(&target, "ci/build/a/00000000000000aa");
        let build = File::open(target.join("busy/.cargo-build-lock")).unwrap();
        build.lock().unwrap();

        let report = sweep(&target);
        assert_eq!(counts(&report), [("busy", 0, 0), ("ci", 1, 1)]);
        assert!(report[0].busy);
        assert!(locked.exists());
        assert!(!free.exists());

        build.unlock().unwrap();
        drop(build);
        assert_eq!(counts(&sweep(&target)), [("busy", 1, 1), ("ci", 0, 0)]);
        assert!(!locked.exists());
        fs::remove_dir_all(&target).unwrap();
    }
}
