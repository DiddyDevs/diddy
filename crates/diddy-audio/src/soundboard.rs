#[cfg(not(target_family = "wasm"))]
use std::fs::{self, File, OpenOptions};
#[cfg(not(target_family = "wasm"))]
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
#[cfg(not(target_family = "wasm"))]
use tempfile::NamedTempFile;

use crate::AudioFailure;
use crate::decode::{self, MAX_SECONDS, PcmClip};
use crate::failure;
use crate::track::{TrackPcm, to_i16};

pub type ClipId = uuid::Uuid;

const MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_NAME_CHARS: usize = 40;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Clip {
    pub id: ClipId,
    pub name: String,
    pub emoji: Option<String>,
    /// Clip gain as a percentage, before the master volume for local playback.
    pub volume: u8,
    /// Older libraries did not store the duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Where the clip came from on MyInstants (`/media/sounds/…`). `None`
    /// for own files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub myinstants: Option<String>,
    /// The key that plays the clip in a call, as the settings store keys
    /// (`ctrl+alt+1`). Kept on this device only: keyboards differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
    format: Format,
}

/// A sound from the web, ready to be heard and to be added to the library.
#[derive(Debug)]
pub struct DownloadedClip {
    /// The file to store.
    bytes: Vec<u8>,
    format: Format,
    pcm: PcmClip,
}

impl DownloadedClip {
    /// What the clip will sound like.
    pub fn preview(&self) -> TrackPcm {
        TrackPcm {
            sample_rate: self.pcm.sample_rate,
            channels: self.pcm.channels,
            samples: self
                .pcm
                .samples
                .iter()
                .map(|s| to_i16(*s))
                .collect::<Vec<_>>()
                .into(),
        }
    }
}

/// Reads a downloaded sound and cuts it to the longest a clip may be. The
/// file is kept as it is when all of it can be used, and otherwise stored as
/// WAV. Decodes, so call it off the UI thread.
pub fn prepare_download(bytes: Vec<u8>, extension: &str) -> Result<DownloadedClip> {
    let (pcm, left_out) =
        decode::decode_start(bytes.clone(), extension, MAX_SECONDS).map_err(failure::unusable)?;
    let (bytes, format) = match Format::from_extension(extension) {
        Some(format) if !left_out && bytes.len() as u64 <= MAX_BYTES => (bytes, format),
        _ => (wav(&pcm), Format::Wav),
    };
    check_size(&bytes)?;
    Ok(DownloadedClip { bytes, format, pcm })
}

/// A 16-bit WAV file of `pcm`.
fn wav(pcm: &PcmClip) -> Vec<u8> {
    let data_len = (pcm.samples.len() * 2) as u32;
    let block_align = pcm.channels * 2;
    let mut wav = Vec::with_capacity(44 + pcm.samples.len() * 2);
    wav.extend(b"RIFF");
    wav.extend((36 + data_len).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    // Uncompressed PCM.
    wav.extend(1_u16.to_le_bytes());
    wav.extend(pcm.channels.to_le_bytes());
    wav.extend(pcm.sample_rate.to_le_bytes());
    wav.extend((pcm.sample_rate * u32::from(block_align)).to_le_bytes());
    wav.extend(block_align.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(data_len.to_le_bytes());
    for sample in &pcm.samples {
        wav.extend(to_i16(*sample).to_le_bytes());
    }
    wav
}

/// What adding a downloaded sound did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Added {
    New(Clip),
    /// A clip of the same name was there without a source; it is now known as
    /// this sound.
    Linked(Clip),
    AlreadyThere,
}

impl Added {
    /// The clip that is now known by its source for the first time.
    pub fn changed(&self) -> Option<&Clip> {
        match self {
            Added::New(clip) | Added::Linked(clip) => Some(clip),
            Added::AlreadyThere => None,
        }
    }
}

/// The name a downloaded sound is kept under.
pub fn clip_name(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(MAX_NAME_CHARS).collect();
    match name.trim_end() {
        "" => "sound".to_owned(),
        name => name.to_owned(),
    }
}

/// The clip that already is the sound `name` from `source`: the one from that
/// source, else one of that name.
fn existing(clips: &[Clip], name: &str, source: &str) -> Option<usize> {
    let name = name.to_lowercase();
    clips
        .iter()
        .position(|clip| clip.myinstants.as_deref() == Some(source))
        .or_else(|| {
            clips
                .iter()
                .position(|clip| clip.name.to_lowercase() == name)
        })
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Ogg,
    Mp3,
    Wav,
    Flac,
}

impl Format {
    fn from_path(path: &Path) -> Result<Self> {
        let extension = path.extension().and_then(|extension| extension.to_str());
        match extension.and_then(Self::from_extension) {
            Some(format) => Ok(format),
            None => bail!(AudioFailure::ClipFormat),
        }
    }

    fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "ogg" => Some(Self::Ogg),
            "mp3" => Some(Self::Mp3),
            "wav" => Some(Self::Wav),
            "flac" => Some(Self::Flac),
            _ => None,
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Ogg => "ogg",
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
        }
    }
}

/// A library in the selected Diddy data directory.
///
/// Run library operations off the UI thread, as they perform synchronous file I/O.
#[derive(Clone, Debug)]
pub struct Soundboard {
    directory: PathBuf,
}

impl Soundboard {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            directory: data_dir.as_ref().join("soundboard"),
        }
    }

    /// Where the clips and their list are kept.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    #[cfg(target_family = "wasm")]
    pub fn list(&self) -> Result<Vec<Clip>> {
        let path = self.directory.join("soundboard.json");
        match crate::browser_storage::read(&path)? {
            Some(data) => Ok(serde_json::from_slice(&data)?),
            None => Ok(Vec::new()),
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn list(&self) -> Result<Vec<Clip>> {
        let file = match File::open(self.directory.join("soundboard.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).context("open soundboard metadata"),
        };
        serde_json::from_reader(file).context("read soundboard metadata")
    }

    /// Copy and validate a clip, deriving its initial display name from the source file.
    #[cfg(not(target_family = "wasm"))]
    pub fn import(&self, source: impl AsRef<Path>) -> Result<Clip> {
        let source = source.as_ref();
        let format = Format::from_path(source)?;
        self.import_bytes(source, format, read_clip(source)?)
    }

    #[cfg(target_family = "wasm")]
    pub fn import_chosen(&self, source: &Path, bytes: Vec<u8>) -> Result<Clip> {
        self.import_bytes(source, Format::from_path(source)?, bytes)
    }

    fn import_bytes(&self, source: &Path, format: Format, bytes: Vec<u8>) -> Result<Clip> {
        check_size(&bytes)?;
        let pcm = decode::decode(bytes.clone(), format.extension()).map_err(failure::unusable)?;
        let name = source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::trim)
            .filter(|stem| !stem.is_empty())
            .unwrap_or("Sound clip");
        let clip = Clip {
            id: ClipId::new_v4(),
            name: name.into(),
            emoji: None,
            volume: 100,
            duration_ms: Some(pcm.duration_ms()),
            myinstants: None,
            hotkey: None,
            format,
        };
        #[cfg(not(target_family = "wasm"))]
        let _lock = self.lock()?;
        let clips = self.list()?;
        self.store(clips, clip, &bytes)
    }

    /// Adds a sound downloaded from `source`, unless it is already there.
    pub fn add_download(
        &self,
        name: &str,
        source: &str,
        download: DownloadedClip,
    ) -> Result<Added> {
        let name = clip_name(name);
        #[cfg(not(target_family = "wasm"))]
        let _lock = self.lock()?;
        let mut clips = self.list()?;
        if let Some(index) = existing(&clips, &name, source) {
            if clips[index].myinstants.is_some() {
                return Ok(Added::AlreadyThere);
            }
            clips[index].myinstants = Some(source.to_owned());
            self.save(&clips)?;
            return Ok(Added::Linked(clips.swap_remove(index)));
        }
        let clip = Clip {
            id: ClipId::new_v4(),
            name,
            emoji: None,
            volume: 100,
            duration_ms: Some(download.pcm.duration_ms()),
            myinstants: Some(source.to_owned()),
            hotkey: None,
            format: download.format,
        };
        self.store(clips, clip, &download.bytes).map(Added::New)
    }

    /// Writes the file of `clip` and appends it to `clips`. The caller holds
    /// the lock.
    fn store(&self, mut clips: Vec<Clip>, clip: Clip, bytes: &[u8]) -> Result<Clip> {
        let path = self.clip_path(&clip);
        #[cfg(target_family = "wasm")]
        crate::browser_storage::write(&path, "", bytes)?;
        #[cfg(not(target_family = "wasm"))]
        {
            let mut file = NamedTempFile::new_in(&self.directory)?;
            file.write_all(bytes)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(&path)
                .context("store soundboard clip")?;
        }
        clips.push(clip.clone());
        if let Err(error) = self.save(&clips) {
            remove_clip_file(&path);
            return Err(error);
        }
        Ok(clip)
    }

    pub fn rename(&self, id: ClipId, name: &str) -> Result<()> {
        let name = name.trim();
        ensure!(!name.is_empty(), "clip name must not be empty");
        self.update(id, |clip| clip.name = name.into())
    }

    pub fn set_emoji(&self, id: ClipId, emoji: Option<String>) -> Result<()> {
        self.update(id, |clip| clip.emoji = emoji)
    }

    pub fn set_volume(&self, id: ClipId, volume: u8) -> Result<()> {
        self.update(id, |clip| clip.volume = volume.min(100))
    }

    /// Sets or clears the key that plays the clip.
    pub fn set_hotkey(&self, id: ClipId, hotkey: Option<String>) -> Result<()> {
        self.update(id, |clip| clip.hotkey = hotkey)
    }

    /// Remembers where a clip came from on MyInstants.
    pub fn set_source(&self, id: ClipId, source: &str) -> Result<()> {
        self.update(id, |clip| clip.myinstants = Some(source.to_owned()))
    }

    pub fn delete(&self, id: ClipId) -> Result<()> {
        #[cfg(not(target_family = "wasm"))]
        let _lock = self.lock()?;
        let mut clips = self.list()?;
        let index = clips
            .iter()
            .position(|clip| clip.id == id)
            .context("unknown soundboard clip")?;
        let clip = clips.remove(index);
        // Publish the new list before removing bytes referenced by the previous list.
        self.save(&clips)?;
        let path = self.clip_path(&clip);
        clip_cache_remove(&path);
        remove_clip_file(&path);
        Ok(())
    }

    /// Decode the stored file at its native rate and channel count for playback or mixing.
    pub fn decode_pcm(&self, id: ClipId) -> Result<PcmClip> {
        self.load_clip(id).map(|(_, pcm)| pcm)
    }

    /// Reads the duration from the file if the clip predates duration metadata.
    pub fn duration_ms(&self, clip: &Clip) -> Result<u64> {
        match clip.duration_ms {
            Some(duration) => Ok(duration),
            None => Ok(self.decode_stored_clip(clip)?.duration_ms()),
        }
    }

    /// Loads the PCM and its volume from the same metadata snapshot.
    pub fn decode_for_call(&self, id: ClipId) -> Result<(PcmClip, u8)> {
        self.load_clip(id).map(|(clip, pcm)| (pcm, clip.volume))
    }

    pub(crate) fn load_clip(&self, id: ClipId) -> Result<(Clip, PcmClip)> {
        let clip = self
            .list()?
            .into_iter()
            .find(|clip| clip.id == id)
            .context("unknown soundboard clip")?;
        let pcm = self.decode_stored_clip(&clip)?;
        Ok((clip, pcm))
    }

    fn decode_stored_clip(&self, clip: &Clip) -> Result<PcmClip> {
        let path = self.clip_path(clip);
        // Browser clip IDs are immutable and a delete evicts the cache.
        #[cfg(target_family = "wasm")]
        let stamp = Some((0, None));
        #[cfg(not(target_family = "wasm"))]
        let stamp = fs::metadata(&path)
            .ok()
            .map(|meta| (meta.len(), meta.modified().ok()));
        if let Some(stamp) = stamp
            && let Some(cached) = clip_cache_get(&path, stamp)
        {
            return Ok((*cached).clone());
        }
        let bytes = read_clip(&path)?;
        let pcm =
            decode::decode(bytes, clip.format.extension()).context("decode soundboard clip")?;
        if let Some(stamp) = stamp {
            clip_cache_put(path, stamp, std::sync::Arc::new(pcm.clone()));
        }
        Ok(pcm)
    }

    fn update(&self, id: ClipId, change: impl FnOnce(&mut Clip)) -> Result<()> {
        #[cfg(not(target_family = "wasm"))]
        let _lock = self.lock()?;
        let mut clips = self.list()?;
        let clip = clips
            .iter_mut()
            .find(|clip| clip.id == id)
            .context("unknown soundboard clip")?;
        change(clip);
        self.save(&clips)
    }

    #[cfg(not(target_family = "wasm"))]
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.directory).context("create soundboard directory")?;
        // Lock a separate file because publishing metadata replaces the JSON file.
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        // Private like the library itself (NamedTempFile files are 0600).
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(self.directory.join(".lock"))?;
        file.lock().context("lock soundboard library")?;
        Ok(file)
    }

    #[cfg(target_family = "wasm")]
    fn save(&self, clips: &[Clip]) -> Result<()> {
        crate::browser_storage::write(
            &self.directory.join("soundboard.json"),
            "",
            &serde_json::to_vec(clips)?,
        )
    }

    #[cfg(not(target_family = "wasm"))]
    fn save(&self, clips: &[Clip]) -> Result<()> {
        let mut file = NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer_pretty(file.as_file_mut(), clips)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("soundboard.json"))
            .context("publish soundboard metadata")?;
        Ok(())
    }

    fn clip_path(&self, clip: &Clip) -> PathBuf {
        self.directory
            .join(format!("{}.{}", clip.id, clip.format.extension()))
    }
}

/// Bounded LRU cache of decoded soundboard clips so repeated presses play
/// immediately without re-reading and re-decoding from disk.
const CLIP_CACHE_MAX_ENTRIES: usize = 8;
const CLIP_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;

type ClipStamp = (u64, Option<std::time::SystemTime>);

struct CachedClip {
    path: PathBuf,
    stamp: ClipStamp,
    pcm: std::sync::Arc<PcmClip>,
    bytes: usize,
}

#[derive(Default)]
struct ClipCache {
    entries: std::collections::VecDeque<CachedClip>,
    bytes: usize,
}

impl ClipCache {
    fn get(&mut self, path: &Path, stamp: ClipStamp) -> Option<std::sync::Arc<PcmClip>> {
        let idx = self
            .entries
            .iter()
            .position(|entry| entry.path == path && entry.stamp == stamp)?;
        let entry = self.entries.remove(idx)?;
        let pcm = entry.pcm.clone();
        self.entries.push_back(entry);
        Some(pcm)
    }

    fn remove(&mut self, path: &Path) {
        if let Some(idx) = self.entries.iter().position(|entry| entry.path == path)
            && let Some(old) = self.entries.remove(idx)
        {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
    }

    fn put(&mut self, path: PathBuf, stamp: ClipStamp, pcm: std::sync::Arc<PcmClip>) {
        let bytes = pcm.samples.len() * std::mem::size_of::<f32>();
        if bytes > CLIP_CACHE_MAX_BYTES {
            return;
        }
        self.remove(&path);
        while self.entries.len() >= CLIP_CACHE_MAX_ENTRIES
            || self.bytes + bytes > CLIP_CACHE_MAX_BYTES
        {
            if let Some(old) = self.entries.pop_front() {
                self.bytes = self.bytes.saturating_sub(old.bytes);
            } else {
                break;
            }
        }
        self.bytes += bytes;
        self.entries.push_back(CachedClip {
            path,
            stamp,
            pcm,
            bytes,
        });
    }
}

fn clip_cache() -> &'static std::sync::Mutex<ClipCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<ClipCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn clip_cache_get(path: &Path, stamp: ClipStamp) -> Option<std::sync::Arc<PcmClip>> {
    clip_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(path, stamp)
}

fn clip_cache_put(path: PathBuf, stamp: ClipStamp, pcm: std::sync::Arc<PcmClip>) {
    clip_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .put(path, stamp, pcm);
}

fn clip_cache_remove(path: &Path) {
    clip_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(path);
}

fn read_clip(path: &Path) -> Result<Vec<u8>> {
    #[cfg(target_family = "wasm")]
    let bytes = crate::browser_storage::read(path)?.context(AudioFailure::Unreadable)?;
    #[cfg(not(target_family = "wasm"))]
    let bytes = {
        let file = File::open(path).context(AudioFailure::Unreadable)?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .context(AudioFailure::Unreadable)?;
        bytes
    };
    check_size(&bytes)?;
    Ok(bytes)
}
fn check_size(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        AudioFailure::ClipTooLarge {
            megabytes: MAX_BYTES / 1024 / 1024
        }
    );
    Ok(())
}

fn remove_clip_file(path: &Path) {
    #[cfg(target_family = "wasm")]
    let _ = crate::browser_storage::remove(path);
    #[cfg(not(target_family = "wasm"))]
    if let Err(error) = fs::remove_file(path)
        && error.kind() != ErrorKind::NotFound
    {
        tracing::warn!(%error, path = %path.display(), "could not remove soundboard clip file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, rate: u32, channels: u16, samples: &[i16]) {
        let data_len = (samples.len() * 2) as u32;
        let block_align = channels * 2;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(channels.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * u32::from(block_align)).to_le_bytes());
        wav.extend(block_align.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_len.to_le_bytes());
        for sample in samples {
            wav.extend(sample.to_le_bytes());
        }
        fs::write(path, wav).unwrap();
    }

    #[test]
    fn metadata_round_trips_and_delete_removes_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("chime.WAV");
        write_wav(&source, 8_000, 1, &[0, 100, -100, 0]);
        let soundboard = Soundboard::new(dir.path());
        assert!(soundboard.list().unwrap().is_empty());

        let mut clip = soundboard.import(&source).unwrap();
        assert_eq!(clip.name, "chime");
        let copied = soundboard.clip_path(&clip);
        assert_eq!(fs::read(&copied).unwrap(), fs::read(&source).unwrap());
        soundboard.rename(clip.id, " Doorbell ").unwrap();
        soundboard.set_emoji(clip.id, Some("🔔".into())).unwrap();
        soundboard.set_volume(clip.id, 255).unwrap();
        assert_eq!(soundboard.list().unwrap()[0].volume, 100);
        soundboard.set_volume(clip.id, 42).unwrap();
        soundboard
            .set_hotkey(clip.id, Some("ctrl+alt+1".into()))
            .unwrap();
        clip.name = "Doorbell".into();
        clip.emoji = Some("🔔".into());
        clip.volume = 42;
        clip.hotkey = Some("ctrl+alt+1".into());

        let reopened = Soundboard::new(dir.path());
        assert_eq!(reopened.list().unwrap(), [clip.clone()]);
        reopened.delete(clip.id).unwrap();
        assert!(soundboard.list().unwrap().is_empty());
        assert!(!copied.exists());
        assert!(source.is_file());
    }

    #[test]
    fn validates_size_duration_and_file_format() {
        let dir = tempfile::tempdir().unwrap();
        let soundboard = Soundboard::new(dir.path());
        let source = dir.path().join("import.wav");
        write_wav(&source, 8_000, 1, &vec![0; 160_000]);
        let accepted = soundboard.import(&source).unwrap();

        write_wav(&source, 8_000, 1, &vec![0; 160_001]);
        let failure = |source: &Path| -> AudioFailure {
            let error = soundboard.import(source).unwrap_err();
            error.downcast().expect("a failure the interface words")
        };
        assert_eq!(failure(&source), AudioFailure::TooLong { seconds: 20 });

        fs::write(&source, vec![0; MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(
            failure(&source),
            AudioFailure::ClipTooLarge { megabytes: 8 }
        );

        fs::write(&source, b"not a WAV file").unwrap();
        assert_eq!(failure(&source), AudioFailure::Unusable);
        let missing = |name| failure(&dir.path().join(name));
        assert_eq!(missing("unsupported.aac"), AudioFailure::ClipFormat);
        assert_eq!(missing("gone.wav"), AudioFailure::Unreadable);
        assert_eq!(soundboard.list().unwrap(), [accepted]);
    }

    #[test]
    fn decodes_a_tiny_wav_to_interleaved_pcm() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("stereo.wav");
        write_wav(&source, 16_000, 2, &[0, 16_384, -16_384, -32_768]);
        let soundboard = Soundboard::new(dir.path());
        let clip = soundboard.import(&source).unwrap();
        fs::remove_file(source).unwrap();

        let pcm = soundboard.decode_pcm(clip.id).unwrap();
        assert_eq!(pcm.sample_rate, 16_000);
        assert_eq!(pcm.channels, 2);
        assert_eq!(pcm.samples, [0.0, 0.5, -0.5, -1.0]);
    }

    fn wav_bytes(rate: u32, samples: &[i16]) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.wav");
        write_wav(&path, rate, 1, samples);
        fs::read(path).unwrap()
    }

    #[test]
    fn a_long_download_is_cut_to_twenty_seconds() {
        let long = wav_bytes(8_000, &vec![1_000; 30 * 8_000]);
        let cut = prepare_download(long, "wav").unwrap();
        assert_eq!(cut.pcm.duration_ms(), 20_000);
        assert_eq!(cut.preview().duration().as_secs(), 20);

        let dir = tempfile::tempdir().unwrap();
        let soundboard = Soundboard::new(dir.path());
        let added = soundboard
            .add_download("Long", "/media/sounds/long.wav", cut)
            .unwrap();
        let clip = added.changed().unwrap();
        assert_eq!(clip.duration_ms, Some(20_000));
        // What was stored plays, and is no longer than that.
        let pcm = soundboard.decode_pcm(clip.id).unwrap();
        assert_eq!(pcm.samples.len(), 20 * 8_000);
    }

    #[test]
    fn a_short_download_keeps_its_file_and_an_unknown_format_becomes_wav() {
        let short = wav_bytes(8_000, &[0, 100, -100, 0]);
        let kept = prepare_download(short.clone(), "WAV").unwrap();
        assert_eq!(kept.bytes, short);
        let converted = prepare_download(short, "bin").unwrap();
        assert_eq!(converted.format, Format::Wav);
        assert_eq!(converted.pcm.samples.len(), 4);
        assert!(prepare_download(b"<html>".to_vec(), "mp3").is_err());
    }

    #[test]
    fn a_download_is_added_once_and_remembers_its_source() {
        let dir = tempfile::tempdir().unwrap();
        let soundboard = Soundboard::new(dir.path());
        let download = || prepare_download(wav_bytes(8_000, &[0; 8]), "wav").unwrap();
        let add =
            |name: &str, source: &str| soundboard.add_download(name, source, download()).unwrap();

        let Added::New(clip) = add("  Air \n horn ", "/media/sounds/a.wav") else {
            panic!("not added");
        };
        assert_eq!(clip.name, "Air horn");
        // The same source, even under another name, and the same name.
        assert_eq!(add("Other", "/media/sounds/a.wav"), Added::AlreadyThere);
        assert_eq!(add("air HORN", "/media/sounds/b.wav"), Added::AlreadyThere);
        assert_eq!(soundboard.list().unwrap(), [clip]);

        // An own file of that name is linked to the source.
        let source = dir.path().join("Bell.wav");
        write_wav(&source, 8_000, 1, &[0; 8]);
        let own = soundboard.import(&source).unwrap();
        assert_eq!(own.myinstants, None);
        let Added::Linked(linked) = add("bell", "/media/sounds/bell.wav") else {
            panic!("not linked");
        };
        assert_eq!(linked.id, own.id);
        assert_eq!(linked.myinstants.as_deref(), Some("/media/sounds/bell.wav"));
        assert_eq!(soundboard.list().unwrap()[1], linked);
    }

    #[test]
    fn names_are_tidied_and_cut() {
        assert_eq!(clip_name(" \t "), "sound");
        assert_eq!(clip_name(&"é".repeat(50)), "é".repeat(MAX_NAME_CHARS));
        assert_eq!(clip_name(&format!("{} x", "a".repeat(39))), "a".repeat(39));
    }
}
