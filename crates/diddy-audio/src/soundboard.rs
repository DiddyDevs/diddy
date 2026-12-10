use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::decode::{self, PcmClip};

pub type ClipId = uuid::Uuid;

const MAX_BYTES: u64 = 1_000_000;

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
    format: Format,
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
        match extension.map(str::to_ascii_lowercase).as_deref() {
            Some("ogg") => Ok(Self::Ogg),
            Some("mp3") => Ok(Self::Mp3),
            Some("wav") => Ok(Self::Wav),
            Some("flac") => Ok(Self::Flac),
            _ => bail!("soundboard clips must be Ogg, MP3, WAV or FLAC"),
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

    pub fn list(&self) -> Result<Vec<Clip>> {
        let file = match File::open(self.directory.join("soundboard.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).context("open soundboard metadata"),
        };
        serde_json::from_reader(file).context("read soundboard metadata")
    }

    /// Copy and validate a clip, deriving its initial display name from the source file.
    pub fn import(&self, source: impl AsRef<Path>) -> Result<Clip> {
        let source = source.as_ref();
        let format = Format::from_path(source)?;
        let bytes = read_clip(source)?;
        let pcm = decode::decode(bytes.clone(), format.extension())
            .context("validate soundboard clip")?;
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
            format,
        };
        let _lock = self.lock()?;
        let mut clips = self.list()?;
        let mut file = NamedTempFile::new_in(&self.directory)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        let path = self.clip_path(&clip);
        file.persist_noclobber(&path)
            .context("store soundboard clip")?;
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

    pub fn delete(&self, id: ClipId) -> Result<()> {
        let _lock = self.lock()?;
        let mut clips = self.list()?;
        let index = clips
            .iter()
            .position(|clip| clip.id == id)
            .context("unknown soundboard clip")?;
        let clip = clips.remove(index);
        // Publish the new list before removing bytes referenced by the previous list.
        self.save(&clips)?;
        remove_clip_file(&self.clip_path(&clip));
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
        let bytes = read_clip(&self.clip_path(clip))?;
        decode::decode(bytes, clip.format.extension()).context("decode soundboard clip")
    }

    fn update(&self, id: ClipId, change: impl FnOnce(&mut Clip)) -> Result<()> {
        let _lock = self.lock()?;
        let mut clips = self.list()?;
        let clip = clips
            .iter_mut()
            .find(|clip| clip.id == id)
            .context("unknown soundboard clip")?;
        change(clip);
        self.save(&clips)
    }

    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.directory).context("create soundboard directory")?;
        // Lock a separate file because publishing metadata replaces the JSON file.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join(".lock"))?;
        file.lock().context("lock soundboard library")?;
        Ok(file)
    }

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

fn read_clip(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        "soundboard clips must be at most {MAX_BYTES} bytes"
    );
    Ok(bytes)
}

fn remove_clip_file(path: &Path) {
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
        clip.name = "Doorbell".into();
        clip.emoji = Some("🔔".into());
        clip.volume = 42;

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
        write_wav(&source, 8_000, 1, &vec![0; 40_000]);
        let accepted = soundboard.import(&source).unwrap();

        write_wav(&source, 8_000, 1, &vec![0; 40_001]);
        let error = soundboard.import(&source).unwrap_err();
        assert!(format!("{error:#}").contains("5 seconds"));

        fs::write(&source, vec![0; MAX_BYTES as usize + 1]).unwrap();
        let error = soundboard.import(&source).unwrap_err();
        assert!(format!("{error:#}").contains("1000000 bytes"));

        fs::write(&source, b"not a WAV file").unwrap();
        assert!(soundboard.import(&source).is_err());
        assert!(
            soundboard
                .import(dir.path().join("unsupported.aac"))
                .is_err()
        );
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
}
