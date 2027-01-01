//! Media that plays while it downloads (#640).
//!
//! The file goes to disk as it arrives and [`MediaReader`]s block until the
//! bytes they ask for are there, so a player can start long before the end
//! has arrived. Encrypted media stays encrypted on disk and is decrypted
//! while reading (AES-CTR can start at any byte); its SHA-256 can only be
//! checked once the download is complete. Until then the server can have
//! changed any byte, so encrypted files up to [`STREAM_UNCHECKED_ABOVE`] are
//! held back from readers until the hash matched (#878); only bigger ones
//! play while they download, and fail all readers if the hash turns out
//! wrong. Finished files stay in a size-bounded cache on disk, so playing
//! them again starts at once.
//!
//! Synapse does not answer range requests, so the file always arrives from
//! its first byte to its last.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use aes::Aes256;
use aes::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use anyhow::{Context as _, Result, bail};
use matrix_sdk::ruma::events::room::{
    EncryptedFile, EncryptedFileHash, EncryptedFileHashAlgorithm, EncryptedFileInfo, MediaSource,
};
use sha2::{Digest, Sha256};

use crate::media_message::MediaSourceRef;
use crate::paths::AppPaths;
use crate::service::Core;

type Aes256Ctr = ctr::Ctr128BE<Aes256>;

/// Finished downloads kept on disk at most, all files together.
const CACHE_LIMIT: u64 = 1024 * 1024 * 1024;
/// Unfinished downloads older than this are left over from a crash.
const STALE_PART: Duration = Duration::from_secs(24 * 60 * 60);
const PART: &str = "part";
/// An encrypted file bigger than this plays before its hash is checked:
/// waiting for the whole of it would take too long.
const STREAM_UNCHECKED_ABOVE: u64 = 32 * 1024 * 1024;
const WRONG_HASH: &str = "the file was changed on the server (its hash does not match)";

/// Whether readers must wait for the hash check before they get any byte.
/// `stated_size` is what the sender wrote into the (encrypted) event, which
/// the server cannot change; the `Content-Length` of the download must not
/// decide this, the server chooses it. Plain files have no hash to wait for.
fn held_until_checked(encrypted: bool, stated_size: Option<u64>) -> bool {
    encrypted && stated_size.is_none_or(|size| size <= STREAM_UNCHECKED_ABOVE)
}

/// What has arrived so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State {
    /// Bytes on disk, from the start of the file.
    written: u64,
    /// The length of the whole file, once the server said it.
    total: Option<u64>,
    done: bool,
    error: Option<String>,
    /// Readers get nothing before `done`, see [`held_until_checked`].
    held: bool,
    /// The bytes are not the ones the sender encrypted: none may be used any
    /// more, unlike after a download that merely broke off.
    wrong_hash: bool,
    /// Where the file is: the partial file, then its place in the cache.
    path: PathBuf,
}

/// What a read of up to `want` bytes at `pos` can do now.
#[derive(Debug, PartialEq, Eq)]
enum Available {
    Bytes(usize),
    End,
    Wait,
    Failed(String),
}

impl State {
    fn available(&self, pos: u64, want: usize) -> Available {
        let readable = !self.wrong_hash && (self.done || !self.held);
        if readable && pos < self.written {
            let left = self.written - pos;
            return Available::Bytes(usize::try_from(left).unwrap_or(usize::MAX).min(want));
        }
        if let Some(error) = &self.error {
            return Available::Failed(error.clone());
        }
        if self.done {
            return Available::End;
        }
        Available::Wait
    }

    /// The length a reader can seek from the end of, or `None` to wait.
    fn length(&self) -> Option<Result<u64, String>> {
        if let Some(error) = &self.error {
            return Some(Err(error.clone()));
        }
        if self.done {
            return Some(Ok(self.written));
        }
        self.total.map(Ok)
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn new(state: State) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(state),
            changed: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    fn fail(&self, error: String) {
        self.update(|state| {
            if !state.done {
                state.error.get_or_insert(error);
            }
        });
    }

    /// The hash does not match: what has arrived is not to be used either.
    fn reject(&self) {
        self.update(|state| {
            state.wrong_hash = true;
            state.error = Some(WRONG_HASH.to_owned());
        });
    }

    /// Blocks until `want` bytes at `pos` (or fewer) are there, the file
    /// ends or the download fails.
    fn wait_for(&self, pos: u64, want: usize) -> io::Result<(usize, PathBuf)> {
        let mut state = self.lock();
        loop {
            match state.available(pos, want) {
                Available::Bytes(n) => return Ok((n, state.path.clone())),
                Available::End => return Ok((0, state.path.clone())),
                Available::Failed(error) => return Err(io::Error::other(error)),
                Available::Wait => {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
    }

    fn wait_length(&self) -> io::Result<u64> {
        let mut state = self.lock();
        loop {
            match state.length() {
                Some(Ok(length)) => return Ok(length),
                Some(Err(error)) => return Err(io::Error::other(error)),
                None => {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
    }
}

/// The key of an encrypted file.
#[derive(Clone)]
pub(crate) struct Cipher {
    key: [u8; 32],
    iv: [u8; 16],
}

impl Cipher {
    pub(crate) fn of(file: &EncryptedFile) -> Result<(Self, [u8; 32])> {
        let EncryptedFileInfo::V2(info) = &file.info else {
            bail!("this file is encrypted in a way Diddy does not know");
        };
        let Some(EncryptedFileHash::Sha256(hash)) =
            file.hashes.get(&EncryptedFileHashAlgorithm::Sha256)
        else {
            bail!("the encrypted file has no SHA-256 hash");
        };
        let cipher = Self {
            key: *info.k.as_inner(),
            iv: *info.iv.as_inner(),
        };
        Ok((cipher, *hash.as_inner()))
    }

    /// Decrypts `buf`, which sits at `pos` in the file.
    pub(crate) fn apply(&self, pos: u64, buf: &mut [u8]) {
        let mut aes = Aes256Ctr::new(&self.key.into(), &self.iv.into());
        aes.seek(pos);
        aes.apply_keystream(buf);
    }
}

/// Cancels the download when the last [`MediaStream`] goes.
struct Download {
    shared: Arc<Shared>,
    task: Mutex<Option<crate::tasks::task::AbortHandle>>,
    #[cfg(not(target_family = "wasm"))]
    runtime: Option<tokio::runtime::Handle>,
}

impl Download {
    fn abort(&self) {
        if let Some(task) = self.task.lock().ok().and_then(|mut task| task.take()) {
            task.abort();
        }
        self.shared.fail("the download was cancelled".to_owned());
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.abort();
        #[cfg(not(target_family = "wasm"))]
        let path = {
            let state = self.shared.lock();
            (!state.done && !state.path.as_os_str().is_empty()).then(|| state.path.clone())
        };
        #[cfg(not(target_family = "wasm"))]
        if let Some(path) = path {
            if let Some(runtime) = &self.runtime {
                runtime.spawn_blocking(move || {
                    let _ = fs::remove_file(path);
                });
            } else {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// A file being downloaded (or already on disk). Cheap to clone; the
/// download stops when the last clone is dropped.
#[derive(Clone)]
pub struct MediaStream {
    download: Arc<Download>,
    cipher: Option<Cipher>,
}

/// How far a [`MediaStream`] got.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamProgress {
    pub received: u64,
    pub total: Option<u64>,
    pub done: bool,
    pub error: Option<String>,
    /// The error is that the file does not match its hash: stop using what
    /// was read of it.
    pub wrong_hash: bool,
}

impl MediaStream {
    /// A reader from the start of the file; reads block until their bytes
    /// have arrived (and, for a small encrypted file, were checked).
    pub fn reader(&self) -> MediaReader {
        MediaReader {
            shared: self.download.shared.clone(),
            cipher: self.cipher.clone(),
            file: None,
            pos: 0,
            window: Vec::new(),
            window_start: 0,
        }
    }

    pub fn progress(&self) -> StreamProgress {
        let state = self.download.shared.lock();
        StreamProgress {
            received: state.written,
            total: if state.done {
                Some(state.written)
            } else {
                state.total
            },
            done: state.done,
            error: state.error.clone(),
            wrong_hash: state.wrong_hash,
        }
    }

    /// Blocks until the length of the file is known: the server may not
    /// say it, and then it is known once the download is complete.
    pub fn wait_length(&self) -> io::Result<u64> {
        self.download.shared.wait_length()
    }

    /// The length of the file if it is known now.
    pub fn length(&self) -> Option<u64> {
        self.download.shared.lock().length().and_then(Result::ok)
    }

    /// Stops the download, for every clone of this stream: readers fail once they have read what
    /// arrived, and the partial file goes with the last clone. A finished download stays.
    pub fn cancel(&self) {
        self.download.abort();
    }
}

/// Bytes a [`MediaReader`] reads (and decrypts) at once.
const WINDOW: usize = 64 * 1024;

/// Reads a [`MediaStream`], decrypting if needed, and waits for bytes that
/// have not arrived yet. Use it on a thread of its own.
///
/// It keeps the last bytes it read: parsers jump back and forth within a
/// small part of the file, and each of those jumps would otherwise read and
/// decrypt it again.
pub struct MediaReader {
    shared: Arc<Shared>,
    cipher: Option<Cipher>,
    file: Option<File>,
    pos: u64,
    /// The bytes last read (decrypted), from `window_start` on.
    window: Vec<u8>,
    window_start: u64,
}

impl MediaReader {
    /// Reads what has arrived at `pos`, up to a window, waiting if nothing
    /// has. Leaves the window empty at the end of the file.
    fn fill(&mut self) -> io::Result<()> {
        self.window.clear();
        self.window_start = self.pos;
        let (n, path) = self.shared.wait_for(self.pos, WINDOW)?;
        if n == 0 {
            return Ok(());
        }
        // Opened only now: before the first byte the file may still move
        // into the cache. An open file keeps reading after the move.
        let file = match &mut self.file {
            Some(file) => file,
            None => self.file.insert(File::open(path)?),
        };
        file.seek(SeekFrom::Start(self.pos))?;
        self.window.resize(n, 0);
        let n = file.read(&mut self.window)?;
        self.window.truncate(n);
        if let Some(cipher) = &self.cipher {
            cipher.apply(self.pos, &mut self.window);
        }
        Ok(())
    }
}

impl Read for MediaReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // Also for what is already in the window.
        if self.shared.lock().wrong_hash {
            return Err(io::Error::other(WRONG_HASH));
        }
        let inside = |reader: &Self| {
            reader.pos >= reader.window_start
                && reader.pos < reader.window_start + reader.window.len() as u64
        };
        if !inside(self) {
            self.fill()?;
            if !inside(self) {
                return Ok(0);
            }
        }
        let offset = (self.pos - self.window_start) as usize;
        let n = buf.len().min(self.window.len() - offset);
        buf[..n].copy_from_slice(&self.window[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for MediaReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target = match pos {
            SeekFrom::Start(to) => Some(to),
            SeekFrom::Current(by) => self.pos.checked_add_signed(by),
            SeekFrom::End(by) => self.shared.wait_length()?.checked_add_signed(by),
        };
        self.pos = target.ok_or_else(|| io::Error::other("seek before the start of the file"))?;
        Ok(self.pos)
    }

    fn stream_position(&mut self) -> io::Result<u64> {
        Ok(self.pos)
    }
}

/// What tells one file from another in the caches. A plain one is its URI: the
/// server chooses what is there anyway. An encrypted one also depends on what
/// it is read with, so what was kept for another reference to the same URI is
/// never taken for it.
pub(crate) fn source_name(source: &MediaSource) -> Result<String> {
    Ok(match source {
        MediaSource::Plain(uri) => uri.to_string(),
        MediaSource::Encrypted(file) => {
            let (cipher, hash) = Cipher::of(file)?;
            // The URI last, after parts of fixed length: none can shift into
            // another.
            let digest = Sha256::new()
                .chain_update(cipher.key)
                .chain_update(cipher.iv)
                .chain_update(hash)
                .chain_update(file.url.as_bytes())
                .finalize();
            format!(
                "mxc://{}/{}",
                crate::media::ENCRYPTED_MEDIA_SERVER,
                hex::encode(digest)
            )
        }
    })
}

/// The file name of `source` in the cache: anything else in the name could be
/// chosen by the server.
pub(crate) fn cache_name(source: &MediaSource) -> Result<String> {
    Ok(hex::encode(Sha256::digest(source_name(source)?)))
}

/// A file of the cache: its name, size and last use.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Cached {
    name: String,
    size: u64,
    used: SystemTime,
}

/// The files to delete so the rest fit in `limit`: the least recently used
/// first. Downloads still in progress (`unfinished` bytes) take their room
/// too, though they are not deleted.
fn evictions(mut files: Vec<Cached>, unfinished: u64, limit: u64) -> Vec<String> {
    let mut total: u64 = files.iter().map(|file| file.size).sum::<u64>() + unfinished;
    files.sort_by_key(|file| file.used);
    let mut gone = Vec::new();
    for file in files {
        if total <= limit {
            break;
        }
        total -= file.size;
        gone.push(file.name);
    }
    gone
}

fn evict(dir: &Path, limit: u64) {
    if check_directory(dir).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut unfinished = 0u64;
    let files = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok()?;
            if meta.is_file() && name.ends_with(PART) {
                unfinished += meta.len();
                return None;
            }
            meta.is_file().then(|| Cached {
                name,
                size: meta.len(),
                used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            })
        })
        .collect();
    for name in evictions(files, unfinished, limit) {
        let _ = fs::remove_file(dir.join(name));
    }
}

const PLAYBACK_DIR_NAME: &str = "video-playback";

/// App-private folder for decrypted files handed to an external player.
/// Kept in the account's data directory instead of the shared system temp
/// directory, so it can be reused safely and does not accumulate new copies
/// on every play.
pub fn video_playback_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(PLAYBACK_DIR_NAME)
}

/// File extensions produced by the external player's video container detection.
pub const VIDEO_EXTENSIONS: [&str; 9] = [
    "mp4", "m4v", "mov", "3gp", "webm", "mkv", "ogv", "avi", "mpg",
];

fn media_cache_dir(paths: &AppPaths) -> PathBuf {
    paths.root_dir().join("media-cache")
}

fn completed_video(name: &str) -> bool {
    name.split_once('.').is_some_and(|(tag, extension)| {
        tag.len() == 64
            && tag
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && VIDEO_EXTENSIONS.contains(&extension)
    })
}

fn check_directory(dir: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a real cache directory",
        ));
    }
    Ok(())
}

/// Missing folders and files that disappear during a scan are harmless.
/// Keep going after other failures so one locked file cannot block cleanup.
fn visit_directory(dir: &Path, mut visit: impl FnMut(fs::DirEntry) -> Result<u64>) -> Result<u64> {
    let entries = match check_directory(dir).and_then(|()| fs::read_dir(dir)) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err).with_context(|| format!("could not read {}", dir.display())),
    };
    let mut total = 0;
    let mut failed = None;
    for entry in entries {
        match entry.map_err(anyhow::Error::from).and_then(&mut visit) {
            Ok(bytes) => total += bytes,
            Err(err)
                if err
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) => {}
            Err(err) => {
                failed.get_or_insert(err);
            }
        }
    }
    failed.map_or(Ok(total), Err)
}

#[derive(Clone, Copy)]
enum CacheAction {
    Measure,
    Clear,
}

impl CacheAction {
    fn finished(self, dir: &Path, include: impl Fn(&str) -> bool) -> Result<u64> {
        visit_directory(dir, |entry| {
            if !include(&entry.file_name().to_string_lossy()) {
                return Ok(0);
            }
            let meta = entry.metadata()?;
            if !meta.is_file() {
                return Ok(0);
            }
            if matches!(self, Self::Clear) {
                fs::remove_file(entry.path())
                    .with_context(|| format!("could not delete {}", entry.path().display()))?;
            }
            Ok(meta.len())
        })
    }

    /// The stream cache is shared. External copies live in the profile root
    /// for the original account and under accounts/<id> for every other one.
    fn profile(self, paths: &AppPaths) -> Result<u64> {
        let shared = self.finished(&media_cache_dir(paths), |name| !name.ends_with(PART));
        let external = |data: &Path| self.finished(&video_playback_dir(data), completed_video);
        let original = external(paths.root_dir());
        let others = visit_directory(&paths.accounts_dir(), |entry| {
            let id = entry.file_name();
            let Some(id) = id.to_str() else { return Ok(0) };
            if !crate::accounts::is_valid_id(id) || id == crate::accounts::ORIGINAL_ID {
                return Ok(0);
            }
            check_directory(&entry.path())?;
            external(&entry.path())
        });
        Ok(shared? + original? + others?)
    }
}

/// Deletes downloads a crash left unfinished. Once per process.
fn sweep_parts(dir: &Path) {
    static SWEPT: OnceLock<()> = OnceLock::new();
    SWEPT.get_or_init(|| {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let stale = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .is_some_and(|modified| {
                    now.duration_since(modified).unwrap_or_default() > STALE_PART
                });
            if stale && entry.file_name().to_string_lossy().ends_with(PART) {
                let _ = fs::remove_file(entry.path());
            }
        }
    });
}

enum PreparedStream {
    Cached {
        path: PathBuf,
        len: u64,
    },
    Download {
        part: PathBuf,
        cached: PathBuf,
        file: File,
    },
}

fn prepare_stream(dir: &Path, name: &str) -> Result<PreparedStream> {
    fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    check_directory(dir)?;
    sweep_parts(dir);
    let cached = dir.join(name);
    if let Ok(meta) = fs::metadata(&cached)
        && meta.is_file()
    {
        // Marks it as used, so the cache keeps it longest.
        if let Ok(file) = OpenOptions::new().append(true).open(&cached) {
            let _ = file.set_modified(SystemTime::now());
        }
        return Ok(PreparedStream::Cached {
            path: cached,
            len: meta.len(),
        });
    }
    // Each download writes its own partial file, so two players of the
    // same file do not step on each other.
    let part = dir.join(format!(
        "{name}.{}.{PART}",
        crate::session::random_string(8)
    ));
    let file = crate::private_file::create(&part)
        .with_context(|| format!("could not create {}", part.display()))?;
    Ok(PreparedStream::Download { part, cached, file })
}

impl Core {
    /// Starts downloading `source` into the disk cache, or opens it there.
    /// Returns at once without touching the filesystem on the calling thread;
    /// read the file with [`MediaStream::reader`]. `stated_size` is the size
    /// the sender put into the event ([`crate::MediaContent::size`]), `None`
    /// if there is none: it decides whether an encrypted file may be read
    /// before its hash was checked.
    pub fn stream_media(
        &self,
        source: &MediaSourceRef,
        stated_size: Option<u64>,
    ) -> Result<MediaStream> {
        let sdk_source = source.to_sdk()?;
        let (uri, cipher, hash) = match &sdk_source {
            MediaSource::Plain(uri) => (uri.to_string(), None, None),
            MediaSource::Encrypted(file) => {
                let (cipher, hash) = Cipher::of(file.as_ref())?;
                (file.url.to_string(), Some(cipher), Some(hash))
            }
        };
        let name = cache_name(&sdk_source)?;
        let dir = media_cache_dir(self.playback_paths());
        let shared = Shared::new(State {
            held: held_until_checked(hash.is_some(), stated_size),
            ..State::default()
        });
        let download = Arc::new(Download {
            shared: shared.clone(),
            task: Mutex::new(None),
            #[cfg(not(target_family = "wasm"))]
            runtime: Some(self.runtime_handle()),
        });
        let core = self.clone();
        let task = self.spawn(async move {
            let dir_for_prep = dir.clone();
            let prepared =
                crate::tasks::task::spawn_blocking(move || prepare_stream(&dir_for_prep, &name))
                    .await;
            let (part, cached, file) = match prepared {
                Ok(Ok(PreparedStream::Cached { path, len })) => {
                    shared.update(|state| {
                        state.written = len;
                        state.total = Some(len);
                        state.done = true;
                        state.path = path;
                    });
                    return;
                }
                Ok(Ok(PreparedStream::Download { part, cached, file })) => (part, cached, file),
                Ok(Err(error)) => {
                    tracing::warn!("preparing the media cache failed: {error:#}");
                    shared.fail(format!("{error:#}"));
                    return;
                }
                Err(error) => {
                    shared.fail(format!("preparing the media cache stopped: {error}"));
                    return;
                }
            };
            shared.update(|state| state.path = part.clone());
            let result = download_into(&core, &uri, file, &shared, hash).await;
            match result {
                Ok(()) => {
                    // Into the cache under its final name; readers that
                    // have the partial file open keep reading it.
                    let shared_for_move = shared.clone();
                    let _ = crate::tasks::task::spawn_blocking(move || {
                        shared_for_move.update(|state| {
                            if fs::rename(&part, &cached).is_ok() {
                                state.path = cached;
                            }
                            state.done = true;
                        });
                        evict(&dir, CACHE_LIMIT);
                    })
                    .await;
                }
                Err(error) => {
                    tracing::warn!("downloading a media file failed: {error:#}");
                    shared.fail(format!("{error:#}"));
                    let _ = crate::tasks::task::spawn_blocking(move || {
                        let _ = fs::remove_file(&part);
                    })
                    .await;
                }
            }
        });
        *download
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(task.abort_handle());
        Ok(MediaStream { download, cipher })
    }
}

impl Core {
    /// The size of the playback cache on disk. The cache is shared by every
    /// account of this profile.
    pub fn playback_cache_size(&self) -> crate::CoreFuture<u64> {
        let paths = self.playback_paths().clone();
        self.run(async move {
            crate::tasks::task::spawn_blocking(move || CacheAction::Measure.profile(&paths))
                .await
                .map_err(crate::tasks::error)
                .context("core task aborted")?
        })
    }

    /// Deletes the playback cache of every account of this profile; what is
    /// playing is downloaded again when it is needed. Returns the freed bytes.
    pub fn clear_playback_cache(&self) -> crate::CoreFuture<u64> {
        let paths = self.playback_paths().clone();
        self.run(async move {
            crate::tasks::task::spawn_blocking(move || CacheAction::Clear.profile(&paths))
                .await
                .map_err(crate::tasks::error)
                .context("core task aborted")?
        })
    }

    /// Writes the file of `source` (decrypted) to `path`, through the disk
    /// cache: no copy of it is held in memory, and a file played before is
    /// not downloaded again. Written under another name first, so a
    /// half-written file is never taken for a finished one.
    #[cfg(not(target_family = "wasm"))]
    pub fn save_media(&self, source: &MediaSourceRef, path: PathBuf) -> crate::CoreFuture<()> {
        // Nothing is shown before the end, so nothing needs to be read early.
        let stream = self.stream_media(source, None);
        self.run(async move { copy_out(stream?, path).await })
    }

    /// [`Core::save_media`] of a download that runs already ([`Core::stream_media`]), whose
    /// progress the caller can follow and which it can [cancel](MediaStream::cancel).
    #[cfg(not(target_family = "wasm"))]
    pub fn save_stream(&self, stream: MediaStream, path: PathBuf) -> crate::CoreFuture<()> {
        self.run(copy_out(stream, path))
    }

    /// Hands the file of `source` (decrypted) to the browser as a download.
    #[cfg(target_family = "wasm")]
    pub fn save_media(&self, source: &MediaSourceRef, path: PathBuf) -> crate::CoreFuture<()> {
        let file = self.fetch_media_source(source.clone(), crate::FetchFormat::File);
        self.run(async move {
            crate::chosen_files::write(&path, file.await?.as_slice())?;
            Ok(())
        })
    }
}

/// [`copy_to`] on a thread of its own: it blocks until the file has arrived.
#[cfg(not(target_family = "wasm"))]
async fn copy_out(stream: MediaStream, path: PathBuf) -> Result<()> {
    crate::tasks::task::spawn_blocking(move || copy_to(&stream, &path))
        .await
        .map_err(crate::tasks::error)
        .context("saving the file was interrupted")?
}

#[cfg(not(target_family = "wasm"))]
fn copy_to(stream: &MediaStream, path: &Path) -> Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(dir)?;
    // A fresh private file opened with a random name and O_EXCL: another
    // local user cannot pre-create a symlink at a predictable `.part` path
    // and make this truncate one of their files.
    let mut temp = tempfile::Builder::new()
        .prefix(".diddy-")
        .suffix(".part")
        .tempfile_in(dir)?;
    io::copy(
        &mut io::BufReader::with_capacity(256 * 1024, stream.reader()),
        temp.as_file_mut(),
    )?;
    // The hash is checked at the very end of the download.
    stream.wait_length()?;
    if let Some(error) = stream.progress().error {
        bail!("{error}");
    }
    temp.as_file_mut().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Writes the file to `file` as it arrives and checks its hash at the end.
/// Disk writes and SHA-256 hashing run on the blocking pool so large video
/// downloads do not stall the Tokio async worker threads.
async fn download_into(
    core: &Core,
    uri: &str,
    file: File,
    shared: &Arc<Shared>,
    hash: Option<[u8; 32]>,
) -> Result<()> {
    let client = core.client().await?;
    download_into_with(
        &client,
        uri,
        file,
        shared,
        hash,
        crate::media_fetch::Timeouts::default(),
        Some(core.subscribe_connected()),
    )
    .await
}

async fn download_into_with(
    client: &matrix_sdk::Client,
    uri: &str,
    mut file: File,
    shared: &Arc<Shared>,
    hash: Option<[u8; 32]>,
    timeouts: crate::media_fetch::Timeouts,
    mut connected: Option<tokio::sync::watch::Receiver<()>>,
) -> Result<()> {
    let authenticated = crate::media_fetch::uses_authenticated_media(client).await?;
    let url = crate::media_fetch::media_url(&client.homeserver(), uri, authenticated, None)?;
    let response =
        crate::media_fetch::get_media(client, &url, authenticated, timeouts.header, &mut connected)
            .await?;
    let cap = crate::media_fetch::MAX_STREAM_BYTES;
    if !crate::media_fetch::within_cap(0, response.content_length(), cap) {
        bail!(crate::media_fetch::too_large(cap));
    }
    shared.update(|state| state.total = response.content_length());
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    let writer_shared = shared.clone();
    let writer = crate::tasks::task::spawn_blocking(move || -> Result<[u8; 32]> {
        let mut sha = Sha256::new();
        while let Some(chunk) = rx.blocking_recv() {
            file.write_all(&chunk)?;
            sha.update(&chunk);
            writer_shared.update(|state| state.written += chunk.len() as u64);
        }
        let digest = sha.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Ok(out)
    });
    let read_result = async {
        let mut received = 0u64;
        let mut stream = response.bytes_stream();
        loop {
            let chunk =
                match crate::media_fetch::next_chunk(&mut stream, timeouts.stall, &mut connected)
                    .await
                {
                    Ok(chunk) => chunk,
                    Err(crate::media_fetch::AttemptError::Reconnected) => {
                        bail!("the connection changed while downloading");
                    }
                    Err(crate::media_fetch::AttemptError::Failed(err)) => return Err(err),
                };
            let Some(chunk) = chunk else {
                return Ok(());
            };
            received = received.saturating_add(chunk.len() as u64);
            if !crate::media_fetch::within_cap(received, None, cap) {
                bail!(crate::media_fetch::too_large(cap));
            }
            if tx.send(chunk.to_vec()).await.is_err() {
                bail!("writing the media file stopped");
            }
        }
    }
    .await;
    drop(tx);
    let digest = writer
        .await
        .map_err(crate::tasks::error)
        .context("writing the media file was interrupted")??;
    read_result?;
    if let Some(expected) = hash
        && digest.as_slice() != expected.as_slice()
    {
        shared.reject();
        bail!(WRONG_HASH);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(url: &str, key: u8, iv: u8, hash: u8) -> MediaSource {
        use matrix_sdk::ruma::serde::Base64;
        serde_json::from_value(serde_json::json!({
            "file": {
                "url": url,
                "key": {
                    "kty": "oct",
                    "key_ops": ["encrypt", "decrypt"],
                    "alg": "A256CTR",
                    "k": Base64::<matrix_sdk::ruma::serde::base64::UrlSafe>::new(vec![key; 32]),
                    "ext": true
                },
                "iv": Base64::<matrix_sdk::ruma::serde::base64::Standard>::new(vec![iv; 16]),
                "hashes": {
                    "sha256": Base64::<matrix_sdk::ruma::serde::base64::Standard>::new(vec![hash; 32])
                },
                "v": "v2"
            }
        }))
        .expect("valid encrypted source")
    }

    #[test]
    fn a_cached_file_belongs_to_one_reference() {
        let url = "mxc://x.org/a";
        let plain = MediaSource::Plain(url.into());
        let name = |source: &MediaSource| cache_name(source).unwrap();
        // Plain files keep the name they had.
        assert_eq!(name(&plain), hex::encode(Sha256::digest(url)));
        let file = reference(url, 1, 2, 3);
        assert_eq!(name(&file), name(&reference(url, 1, 2, 3)));
        for other in [
            plain,
            reference("mxc://x.org/b", 1, 2, 3),
            reference(url, 9, 2, 3),
            reference(url, 1, 9, 3),
            reference(url, 1, 2, 9),
        ] {
            assert_ne!(name(&file), name(&other));
        }
        // The name in the SDK's store is one no message can ask for.
        let stored = source_name(&file).unwrap();
        assert!(crate::media::validate_mxc(&stored).is_err(), "{stored}");
    }

    fn state(written: u64, done: bool) -> State {
        State {
            written,
            total: Some(100),
            done,
            ..State::default()
        }
    }

    #[test]
    fn reads_take_what_has_arrived_and_wait_for_the_rest() {
        assert_eq!(state(10, false).available(0, 64), Available::Bytes(10));
        assert_eq!(state(10, false).available(4, 2), Available::Bytes(2));
        assert_eq!(state(10, false).available(10, 64), Available::Wait);
        assert_eq!(state(10, false).available(50, 64), Available::Wait);
        assert_eq!(state(10, true).available(10, 64), Available::End);
        let mut failed = state(10, false);
        failed.error = Some("gone".into());
        // What is on disk can still be read.
        assert_eq!(failed.available(0, 64), Available::Bytes(10));
        assert_eq!(failed.available(10, 64), Available::Failed("gone".into()));
    }

    #[test]
    fn only_big_or_plain_files_are_read_before_their_hash_is_checked() {
        let limit = STREAM_UNCHECKED_ABOVE;
        for size in [None, Some(0), Some(limit), Some(limit + 1)] {
            assert!(!held_until_checked(false, size), "plain, {size:?}");
        }
        assert!(held_until_checked(true, None));
        assert!(held_until_checked(true, Some(1)));
        assert!(held_until_checked(true, Some(limit)));
        assert!(!held_until_checked(true, Some(limit + 1)));
    }

    #[test]
    fn a_held_file_is_read_only_once_it_was_checked() {
        let mut held = state(100, false);
        held.held = true;
        assert_eq!(held.available(0, 64), Available::Wait);
        held.done = true;
        assert_eq!(held.available(0, 64), Available::Bytes(64));
        assert_eq!(held.available(100, 64), Available::End);
        // Broken off: it was never checked, so nothing of it is handed out.
        held.done = false;
        held.error = Some("gone".into());
        assert_eq!(held.available(0, 64), Available::Failed("gone".into()));
    }

    #[test]
    fn a_wrong_hash_takes_back_what_has_arrived() {
        for held in [false, true] {
            let shared = Shared::new(State {
                held,
                ..state(100, false)
            });
            shared.reject();
            let state = shared.lock();
            for pos in [0, 99, 100] {
                assert_eq!(
                    state.available(pos, 64),
                    Available::Failed(WRONG_HASH.into()),
                    "held {held}, at {pos}"
                );
            }
        }
    }

    #[test]
    fn a_reader_of_a_held_file_waits_for_the_check() {
        for passes in [true, false] {
            let mut reader = reader_over(b"hello", None, 5, false);
            reader.shared.update(|state| state.held = true);
            let shared = reader.shared.clone();
            let waiting = std::thread::spawn(move || {
                let mut all = Vec::new();
                reader
                    .read_to_end(&mut all)
                    .map(|_| all.clone())
                    .map_err(|_| all)
            });
            std::thread::sleep(Duration::from_millis(50));
            assert!(!waiting.is_finished());
            if passes {
                shared.update(|state| state.done = true);
                assert_eq!(waiting.join().unwrap(), Ok(b"hello".to_vec()));
            } else {
                shared.reject();
                assert_eq!(waiting.join().unwrap(), Err(Vec::new()));
            }
        }
    }

    #[test]
    fn a_wrong_hash_also_fails_what_a_reader_holds_already() {
        let mut reader = reader_over(b"hello", None, 5, false);
        let mut one = [0; 1];
        reader.read_exact(&mut one).unwrap();
        reader.shared.reject();
        // The next byte is in the reader's window.
        assert!(reader.read(&mut one).is_err());
    }

    #[test]
    fn the_length_is_known_from_the_server_or_the_end() {
        assert_eq!(state(10, false).length(), Some(Ok(100)));
        let unknown = State {
            written: 10,
            ..State::default()
        };
        assert_eq!(unknown.length(), None);
        let finished = State {
            written: 42,
            done: true,
            ..State::default()
        };
        assert_eq!(finished.length(), Some(Ok(42)));
    }

    #[test]
    fn cache_names_do_not_come_from_the_server() {
        let name = cache_name(&MediaSource::Plain("mxc://example.org/../../etc".into())).unwrap();
        assert_eq!(name.len(), 64);
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn the_least_recently_used_files_leave_first() {
        let at = |secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        let files = vec![
            Cached {
                name: "new".into(),
                size: 40,
                used: at(30),
            },
            Cached {
                name: "old".into(),
                size: 40,
                used: at(10),
            },
            Cached {
                name: "middle".into(),
                size: 40,
                used: at(20),
            },
        ];
        assert_eq!(evictions(files.clone(), 0, 200), Vec::<String>::new());
        assert_eq!(evictions(files.clone(), 0, 80), vec!["old".to_owned()]);
        assert_eq!(
            evictions(files.clone(), 0, 39),
            vec!["old".to_owned(), "middle".to_owned(), "new".to_owned()]
        );
        // Unfinished downloads count, so finished files make room for them.
        assert_eq!(evictions(files, 40, 120), vec!["old".to_owned()]);
    }

    fn encrypted(plain: &[u8]) -> (Vec<u8>, EncryptedFile) {
        use matrix_sdk_base::crypto::AttachmentEncryptor;
        let mut cursor = io::Cursor::new(plain.to_vec());
        let mut encryptor = AttachmentEncryptor::new(&mut cursor);
        let mut cipher = Vec::new();
        encryptor.read_to_end(&mut cipher).unwrap();
        let info = encryptor.finish();
        let mut value = serde_json::to_value(&info).unwrap();
        value["url"] = "mxc://example.org/abc".into();
        let file: EncryptedFile = serde_json::from_value(value).unwrap();
        (cipher, file)
    }

    fn reader_over(bytes: &[u8], cipher: Option<Cipher>, written: u64, done: bool) -> MediaReader {
        // Deleted when the reader goes; already open, so no path is needed.
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        MediaReader {
            shared: Shared::new(State {
                written,
                total: Some(bytes.len() as u64),
                done,
                ..State::default()
            }),
            cipher,
            file: Some(file),
            pos: 0,
            window: Vec::new(),
            window_start: 0,
        }
    }

    #[test]
    fn encrypted_files_decrypt_from_any_position() {
        let plain: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        let (cipher_bytes, file) = encrypted(&plain);
        let (cipher, hash) = Cipher::of(&file).unwrap();
        assert_eq!(Sha256::digest(&cipher_bytes).as_slice(), hash.as_slice());
        let mut reader = reader_over(&cipher_bytes, Some(cipher), plain.len() as u64, true);
        for start in [0usize, 1, 15, 16, 17, 1000, 4999] {
            reader.seek(SeekFrom::Start(start as u64)).unwrap();
            let mut out = vec![0; 300];
            let n = reader.read(&mut out).unwrap();
            assert_eq!(&out[..n], &plain[start..start + n], "at {start}");
        }
        reader.seek(SeekFrom::End(-3)).unwrap();
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, &plain[plain.len() - 3..]);
    }

    #[test]
    fn jumping_around_within_what_was_read_reads_the_right_bytes() {
        let plain: Vec<u8> = (0..200_000u32).map(|i| (i * 13 % 241) as u8).collect();
        let (cipher_bytes, file) = encrypted(&plain);
        let (cipher, _) = Cipher::of(&file).unwrap();
        let mut reader = reader_over(&cipher_bytes, Some(cipher), plain.len() as u64, true);
        for start in [100usize, 50, 70_000, 69_999, 65_535, 65_536, 0, 199_990] {
            reader.seek(SeekFrom::Start(start as u64)).unwrap();
            let mut out = vec![0; 40];
            let n = reader.read(&mut out).unwrap();
            assert!(n > 0);
            assert_eq!(&out[..n], &plain[start..start + n], "at {start}");
        }
    }

    #[test]
    fn readers_wait_for_bytes_that_arrive_later() {
        let bytes = b"hello world".to_vec();
        let mut reader = reader_over(&bytes, None, 5, false);
        let shared = reader.shared.clone();
        let waiting = std::thread::spawn(move || {
            let mut all = Vec::new();
            reader.read_to_end(&mut all).unwrap();
            all
        });
        std::thread::sleep(Duration::from_millis(20));
        shared.update(|state| state.written = 11);
        shared.update(|state| state.done = true);
        assert_eq!(waiting.join().unwrap(), bytes);
    }

    #[test]
    fn a_failed_download_ends_waiting_readers() {
        let mut reader = reader_over(b"hello", None, 2, false);
        let shared = reader.shared.clone();
        let waiting = std::thread::spawn(move || {
            let mut all = Vec::new();
            reader.read_to_end(&mut all)
        });
        std::thread::sleep(Duration::from_millis(20));
        shared.fail("network".into());
        assert!(waiting.join().unwrap().is_err());
    }

    #[test]
    fn clearing_the_playback_cache_frees_finished_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::in_dir(dir.path());
        let second = paths.for_account(&"a".repeat(32));
        assert_eq!(CacheAction::Clear.profile(&second).unwrap(), 0);
        let tag = "b".repeat(64);
        let shared = media_cache_dir(&paths);
        let original = video_playback_dir(paths.data_dir());
        let other = video_playback_dir(second.data_dir());
        for folder in [&shared, &original, &other] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("active.part"), [0; 100]).unwrap();
        }
        fs::write(shared.join(&tag), [0; 10]).unwrap();
        fs::write(original.join(format!("{tag}.mp4")), [0; 5]).unwrap();
        fs::write(other.join(format!("{tag}.webm")), [0; 7]).unwrap();
        fs::write(other.join("unrelated.mp4"), [0; 9]).unwrap();
        assert_eq!(CacheAction::Measure.profile(&second).unwrap(), 22);
        assert_eq!(CacheAction::Clear.profile(&second).unwrap(), 22);
        assert_eq!(CacheAction::Measure.profile(&paths).unwrap(), 0);
        assert_eq!(CacheAction::Clear.profile(&paths).unwrap(), 0);
        assert!(other.join("unrelated.mp4").exists());
        for folder in [&shared, &original, &other] {
            assert!(folder.join("active.part").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_playback_folders_report_incomplete_cleanup_and_leave_targets_alone() {
        for external in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let paths = AppPaths::in_dir(dir.path());
            let outside = tempfile::tempdir().unwrap();
            let shared = media_cache_dir(&paths);
            let video = video_playback_dir(paths.data_dir());
            let (link, real) = if external {
                (video, shared)
            } else {
                (shared, video)
            };
            std::os::unix::fs::symlink(outside.path(), link).unwrap();
            fs::create_dir(&real).unwrap();
            let name = format!("{}.mp4", "c".repeat(64));
            fs::write(real.join(&name), [1]).unwrap();
            fs::write(outside.path().join(&name), [2]).unwrap();
            assert!(CacheAction::Measure.profile(&paths).is_err());
            assert!(CacheAction::Clear.profile(&paths).is_err());
            assert!(outside.path().join(&name).exists());
            assert!(!real.join(&name).exists());
        }
    }

    #[test]
    fn saving_copies_the_decrypted_file_and_leaves_nothing_half_written() {
        let plain: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
        let (cipher_bytes, file) = encrypted(&plain);
        let (cipher, _) = Cipher::of(&file).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cached");
        fs::write(&source, &cipher_bytes).unwrap();
        let stream = |error: Option<String>| MediaStream {
            download: Arc::new(Download {
                shared: Shared::new(State {
                    written: cipher_bytes.len() as u64,
                    total: Some(cipher_bytes.len() as u64),
                    done: error.is_none(),
                    error,
                    path: source.clone(),
                    ..State::default()
                }),
                task: Mutex::new(None),
                runtime: None,
            }),
            cipher: Some(cipher.clone()),
        };
        let target = dir.path().join("saved").join("video.mp4");
        #[cfg(unix)]
        {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            let victim = dir.path().join("victim");
            fs::write(&victim, b"untouched").unwrap();
            let mut part = target.as_os_str().to_owned();
            part.push(".part");
            std::os::unix::fs::symlink(&victim, PathBuf::from(part)).unwrap();
        }
        copy_to(&stream(None), &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), plain);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(fs::read(dir.path().join("victim")).unwrap(), b"untouched");
            assert_eq!(
                target.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
            let mut symlink = target.as_os_str().to_owned();
            symlink.push(".part");
            fs::remove_file(PathBuf::from(symlink)).unwrap();
        }
        let failed = dir.path().join("failed.mp4");
        assert!(copy_to(&stream(Some("hash".into())), &failed).is_err());
        assert!(!failed.exists());
        let leftovers: Vec<_> = fs::read_dir(dir.path().join("saved"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[cfg(not(target_family = "wasm"))]
    mod network {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use matrix_sdk::Client;
        use matrix_sdk::ruma::api::MatrixVersion;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;
        use tokio::sync::{Notify, watch};
        use web_time::Instant;

        use super::*;

        #[allow(clippy::disallowed_methods)]
        async fn test_client(homeserver: &str) -> Client {
            crate::call::install_tls_provider();
            Client::builder()
                .homeserver_url(homeserver)
                .server_versions([MatrixVersion::V1_11])
                .build()
                .await
                .unwrap()
        }

        /// Streaming download that hangs waiting for headers recovers via a
        /// single reconnect retry and writes the full file cleanly.
        #[tokio::test]
        async fn streaming_header_hang_recovers_on_reconnect_and_times_out_otherwise() {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let attempts = Arc::new(AtomicUsize::new(0));
            let hung = Arc::new(Notify::new());
            let shutdown = Arc::new(Notify::new());

            let attempts_srv = attempts.clone();
            let hung_srv = hung.clone();
            let shutdown_srv = shutdown.clone();
            let server = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let attempts = attempts_srv.clone();
                    let hung = hung_srv.clone();
                    let shutdown = shutdown_srv.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 512];
                        let _ = socket.read(&mut buf).await;
                        let req = String::from_utf8_lossy(&buf);
                        if req.contains("/timeout") {
                            shutdown.notified().await;
                            return;
                        }
                        if attempts.fetch_add(1, Ordering::AcqRel) == 0 {
                            hung.notify_one();
                            shutdown.notified().await;
                        } else {
                            let _ = socket
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nstream-yay",
                                )
                                .await;
                            let _ = socket.flush().await;
                        }
                    });
                }
            });

            let client = test_client(&format!("http://{addr}")).await;

            // 1. Header hang + reconnect -> retries once and succeeds.
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("video.part");
            let file = File::create(&part).unwrap();
            let shared = Shared::new(State {
                path: part.clone(),
                ..State::default()
            });
            let (tx, rx) = watch::channel(());
            let client_clone = client.clone();
            let shared_clone = shared.clone();
            let task = tokio::spawn(async move {
                download_into_with(
                    &client_clone,
                    "mxc://example.org/recover",
                    file,
                    &shared_clone,
                    None,
                    crate::media_fetch::Timeouts::default(),
                    Some(rx),
                )
                .await
            });
            tokio::time::timeout(Duration::from_secs(5), hung.notified())
                .await
                .unwrap();
            let reconnect_at = Instant::now();
            tx.send_replace(());
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(reconnect_at.elapsed() < Duration::from_secs(1));
            assert_eq!(fs::read(&part).unwrap(), b"stream-yay");
            assert_eq!(attempts.load(Ordering::Acquire), 2);

            // 2. Header hang without reconnect -> fails at header_timeout (not 24h).
            let part2 = dir.path().join("timeout.part");
            let file2 = File::create(&part2).unwrap();
            let shared2 = Shared::new(State {
                path: part2,
                ..State::default()
            });
            let err = download_into_with(
                &client,
                "mxc://example.org/timeout",
                file2,
                &shared2,
                None,
                crate::media_fetch::Timeouts {
                    header: Duration::from_millis(150),
                    stall: crate::media_fetch::STALL,
                },
                None,
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string().contains("did not answer in time"),
                "{err:#}"
            );

            server.abort();
            shutdown.notify_waiters();
        }

        /// Cancelling ends a save whose download hangs, and nothing of it stays behind.
        #[tokio::test]
        async fn cancelling_a_hanging_download_ends_the_save() {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let shutdown = Arc::new(Notify::new());

            let shutdown_srv = shutdown.clone();
            let server = tokio::spawn(async move {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = [0u8; 512];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nchunk1",
                        )
                        .await;
                    let _ = socket.flush().await;
                    shutdown_srv.notified().await;
                }
            });

            let client = test_client(&format!("http://{addr}")).await;
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("cached.part");
            let file = File::create(&part).unwrap();
            let shared = Shared::new(State {
                path: part.clone(),
                ..State::default()
            });
            let shared_clone = shared.clone();
            let task = tokio::spawn(async move {
                let _ = download_into_with(
                    &client,
                    "mxc://example.org/hang",
                    file,
                    &shared_clone,
                    None,
                    crate::media_fetch::Timeouts::default(),
                    None,
                )
                .await;
            });
            let stream = MediaStream {
                download: Arc::new(Download {
                    shared,
                    task: Mutex::new(Some(task.abort_handle())),
                    runtime: Some(tokio::runtime::Handle::current()),
                }),
                cipher: None,
            };
            let saved = dir.path().join("saved");
            let target = saved.join("file.bin");
            let copy = tokio::spawn(copy_out(stream.clone(), target.clone()));
            tokio::time::timeout(Duration::from_secs(5), async {
                while stream.progress().received == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();

            stream.cancel();
            let err = tokio::time::timeout(Duration::from_secs(2), copy)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(format!("{err:#}").contains("cancelled"), "{err:#}");
            assert!(!target.exists());
            assert_eq!(fs::read_dir(&saved).unwrap().count(), 0);
            // The partial file in the cache goes with the last clone.
            drop(stream);
            tokio::time::timeout(Duration::from_secs(2), async {
                while part.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();

            server.abort();
            shutdown.notify_waiters();
        }

        /// Mid-body stall in `media_stream` aborts right away on reconnect
        /// instead of blocking readers for 60s `STALL`.
        #[tokio::test]
        async fn streaming_mid_body_stall_aborts_immediately_on_reconnect() {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let stalled = Arc::new(Notify::new());
            let shutdown = Arc::new(Notify::new());

            let stalled_srv = stalled.clone();
            let shutdown_srv = shutdown.clone();
            let server = tokio::spawn(async move {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = [0u8; 512];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nchunk1",
                        )
                        .await;
                    let _ = socket.flush().await;
                    stalled_srv.notify_one();
                    shutdown_srv.notified().await;
                }
            });

            let client = test_client(&format!("http://{addr}")).await;
            let dir = tempfile::tempdir().unwrap();
            let part = dir.path().join("stall.part");
            let file = File::create(&part).unwrap();
            let shared = Shared::new(State {
                path: part,
                ..State::default()
            });
            let (tx, rx) = watch::channel(());
            let shared_clone = shared.clone();
            let task = tokio::spawn(async move {
                download_into_with(
                    &client,
                    "mxc://example.org/stall",
                    file,
                    &shared_clone,
                    None,
                    crate::media_fetch::Timeouts::default(),
                    Some(rx),
                )
                .await
            });

            tokio::time::timeout(Duration::from_secs(5), stalled.notified())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
            let reconnect_at = Instant::now();
            tx.send_replace(());
            let err = tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            let elapsed = reconnect_at.elapsed();
            assert!(err.to_string().contains("connection changed"), "{err:#}");
            assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
            eprintln!(
                "[bench] media_stream mid-body stall + reconnect abort (vs 60,000 ms STALL): {:.2} ms",
                elapsed.as_secs_f64() * 1000.0
            );

            server.abort();
            shutdown.notify_waiters();
        }
    }
}
