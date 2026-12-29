use std::collections::HashMap;
#[cfg(not(target_family = "wasm"))]
use std::fs::{self, File};
#[cfg(not(target_family = "wasm"))]
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, bail};
#[cfg(not(target_family = "wasm"))]
use tempfile::NamedTempFile;

use crate::decode::{self, PcmClip};
use crate::failure;
use crate::{AppSound, AudioFailure};

pub const MAX_CUSTOM_SOUND_BYTES: u64 = 800 * 1024;
/// Ringing repeats the file, so a ring tone does not need more.
const MAX_SECONDS: usize = 30;
/// The formats the decoder reads.
const EXTENSIONS: [&str; 4] = ["mp3", "wav", "ogg", "flac"];

/// Own sounds of this device. Cloning shares the list of names.
///
/// Setting and resetting do file I/O; run them off the UI thread.
#[derive(Clone, Debug)]
pub struct CustomSounds {
    directory: PathBuf,
    names: Arc<Mutex<HashMap<AppSound, String>>>,
}

impl CustomSounds {
    /// Reads which sounds have an own file.
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        let directory = data_dir.as_ref().join("sounds");
        // Avoid 23 directory probes on startup when the user has no custom
        // sounds directory yet.
        let names = if cfg!(target_family = "wasm") || directory.is_dir() {
            AppSound::ALL
                .into_iter()
                .filter_map(|sound| Some((sound, stored_file(&directory, sound)?)))
                .filter_map(|(sound, path)| Some((sound, file_name(&path)?)))
                .collect()
        } else {
            HashMap::new()
        };
        Self {
            directory,
            names: Arc::new(Mutex::new(names)),
        }
    }

    /// The file name of the own sound, if `sound` has one.
    pub fn name(&self, sound: AppSound) -> Option<String> {
        self.names().get(&sound).cloned()
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn set(&self, sound: AppSound, source: &Path) -> Result<()> {
        let extension = check_extension(source)?;
        let name = file_name(source).ok_or(AudioFailure::Unusable)?;
        let bytes = read_limited(source)?;
        decode::decode_up_to(bytes.clone(), &extension, MAX_SECONDS).map_err(failure::unusable)?;

        fs::create_dir_all(&self.directory).context(AudioFailure::NoSpace)?;
        let mut file = NamedTempFile::new_in(&self.directory)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        let folder = self.directory.join(sound.id());
        let mut names = self.names();
        replace(file, &folder, &name)?;
        names.insert(sound, name);
        Ok(())
    }

    #[cfg(target_family = "wasm")]
    pub fn set_chosen(&self, sound: AppSound, source: &Path, bytes: Vec<u8>) -> Result<()> {
        let extension = check_extension(source)?;
        let name = file_name(source).ok_or(AudioFailure::Unusable)?;
        check_size(&bytes)?;
        decode::decode_up_to(bytes.clone(), &extension, MAX_SECONDS).map_err(failure::unusable)?;
        crate::browser_storage::write(&self.directory.join(sound.id()), &name, &bytes)?;
        self.names().insert(sound, name);
        Ok(())
    }

    /// Goes back to the built-in sound.
    pub fn reset(&self, sound: AppSound) -> Result<()> {
        let mut names = self.names();
        #[cfg(target_family = "wasm")]
        crate::browser_storage::remove(&self.directory.join(sound.id()))?;
        #[cfg(not(target_family = "wasm"))]
        remove_folder(&self.directory.join(sound.id()))?;
        names.remove(&sound);
        Ok(())
    }

    /// The own sound, decoded; `None` without one or when it cannot be read
    /// any more, so the built-in sound plays.
    pub(crate) fn load(&self, sound: AppSound) -> Option<PcmClip> {
        let path = stored_file(&self.directory, sound)?;
        match read_sound(&path) {
            Ok(pcm) => Some(pcm),
            Err(error) => {
                tracing::warn!("could not read the own sound {}: {error:#}", sound.id());
                None
            }
        }
    }

    /// The sounds whose own file does not play any more, and why. Reads and
    /// decodes all own files.
    pub fn unusable(&self) -> Vec<(AppSound, AudioFailure)> {
        let own: Vec<AppSound> = self.names().keys().copied().collect();
        own.into_iter()
            .filter_map(|sound| {
                let failure = match stored_file(&self.directory, sound) {
                    Some(path) => {
                        let error = read_sound(&path).err()?;
                        error.downcast().unwrap_or(AudioFailure::Damaged)
                    }
                    None => AudioFailure::Unreadable,
                };
                Some((sound, failure))
            })
            .collect()
    }

    fn names(&self) -> std::sync::MutexGuard<'_, HashMap<AppSound, String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The lowercase extension when the decoder reads that format.
fn check_extension(path: &Path) -> Result<String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|extension| EXTENSIONS.contains(&extension.as_str()));
    match extension {
        Some(extension) => Ok(extension),
        None => bail!(AudioFailure::SoundFormat),
    }
}

fn read_sound(path: &Path) -> Result<PcmClip> {
    let extension = check_extension(path)?;
    // It was fine when it was chosen.
    decode::decode_up_to(read_limited(path)?, &extension, MAX_SECONDS)
        .context(AudioFailure::Damaged)
}

#[cfg(not(target_family = "wasm"))]
fn read_limited(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).context(AudioFailure::Unreadable)?;
    let mut bytes = Vec::new();
    file.take(MAX_CUSTOM_SOUND_BYTES + 1)
        .read_to_end(&mut bytes)
        .context(AudioFailure::Unreadable)?;
    check_size(&bytes)?;
    Ok(bytes)
}

#[cfg(target_family = "wasm")]
fn stored_file(directory: &Path, sound: AppSound) -> Option<PathBuf> {
    let key = directory.join(sound.id());
    let name = crate::browser_storage::name(&key)?;
    Some(key.join(file_name(Path::new(&name))?))
}

#[cfg(target_family = "wasm")]
fn read_limited(path: &Path) -> Result<Vec<u8>> {
    let key = path.parent().context(AudioFailure::Unreadable)?;
    let bytes = crate::browser_storage::read(key)?.context(AudioFailure::Unreadable)?;
    check_size(&bytes)?;
    Ok(bytes)
}

fn check_size(bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > MAX_CUSTOM_SOUND_BYTES {
        bail!(AudioFailure::SoundTooLarge {
            kilobytes: MAX_CUSTOM_SOUND_BYTES / 1024
        });
    }
    Ok(())
}

fn file_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    (!name.trim().is_empty()).then(|| name.to_owned())
}

/// The one file in `sounds/<id>`, if there is one.
#[cfg(not(target_family = "wasm"))]
fn stored_file(directory: &Path, sound: AppSound) -> Option<PathBuf> {
    fs::read_dir(directory.join(sound.id()))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.is_file())
}

#[cfg(not(target_family = "wasm"))]
fn replace(file: NamedTempFile, folder: &Path, name: &str) -> Result<()> {
    // Finish writing the new directory before moving the old one aside.
    let staging = tempfile::tempdir_in(folder.parent().context(AudioFailure::NoSpace)?)?;
    let new = staging.path().join("new");
    fs::create_dir(&new)?;
    file.persist(new.join(name))
        .context(AudioFailure::NoSpace)?;
    let old = staging.path().join("old");
    let saved = match fs::rename(folder, &old) {
        Ok(()) => true,
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(err) => return Err(err).context(AudioFailure::PreviousSoundStays),
    };
    if let Err(err) = fs::rename(&new, folder) {
        if saved && let Err(restore) = fs::rename(&old, folder) {
            // Keep the backup even if the filesystem no longer permits a rename.
            let backup = staging.keep();
            tracing::warn!(
                "could not restore sound from {}: {restore}",
                backup.display()
            );
        }
        return Err(err).context(AudioFailure::NoSpace);
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
fn remove_folder(folder: &Path) -> Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).context(AudioFailure::PreviousSoundStays)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, samples: usize) -> Vec<u8> {
        let data_len = (samples * 2) as u32;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_len.to_le_bytes());
        for index in 0..samples {
            wav.extend(((index % 200) as i16 * 50).to_le_bytes());
        }
        wav
    }

    #[test]
    fn failed_replacement_keeps_the_previous_sound() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("message");
        fs::create_dir(&folder).unwrap();
        let old = folder.join("old.wav");
        fs::write(&old, b"saved").unwrap();
        let file = NamedTempFile::new_in(dir.path()).unwrap();
        // The target cannot be written (its parent does not exist).
        assert!(replace(file, &folder, "missing/new.wav").is_err());
        assert_eq!(fs::read(old).unwrap(), b"saved");
    }

    #[test]
    fn replaces_resets_and_remembers_the_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Ding Dong.WAV");
        fs::write(&source, wav(8_000, 4_000)).unwrap();
        let custom = CustomSounds::new(dir.path());
        assert_eq!(custom.name(AppSound::Message), None);
        assert!(custom.load(AppSound::Message).is_none());

        custom.set(AppSound::Message, &source).unwrap();
        assert_eq!(
            custom.name(AppSound::Message).as_deref(),
            Some("Ding Dong.WAV")
        );
        assert_eq!(custom.load(AppSound::Message).unwrap().samples.len(), 4_000);
        assert!(source.is_file());

        // A second file replaces the first one.
        let other = dir.path().join("pling.wav");
        fs::write(&other, wav(8_000, 100)).unwrap();
        custom.set(AppSound::Message, &other).unwrap();
        let reopened = CustomSounds::new(dir.path());
        assert_eq!(
            reopened.name(AppSound::Message).as_deref(),
            Some("pling.wav")
        );
        assert_eq!(reopened.name(AppSound::Mention), None);
        assert_eq!(reopened.load(AppSound::Message).unwrap().samples.len(), 100);

        reopened.reset(AppSound::Message).unwrap();
        assert_eq!(reopened.name(AppSound::Message), None);
        assert!(reopened.load(AppSound::Message).is_none());
        assert_eq!(CustomSounds::new(dir.path()).name(AppSound::Message), None);
        // Resetting a sound without an own file is no error.
        reopened.reset(AppSound::Mention).unwrap();
    }

    #[test]
    fn finds_the_own_sounds_that_do_not_play_any_more() {
        let dir = tempfile::tempdir().unwrap();
        let custom = CustomSounds::new(dir.path());
        let source = dir.path().join("ding.wav");
        fs::write(&source, wav(8_000, 100)).unwrap();
        for sound in [AppSound::Message, AppSound::Mention, AppSound::Mute] {
            custom.set(sound, &source).unwrap();
        }
        assert_eq!(custom.unusable(), []);

        let stored = |sound: AppSound| dir.path().join("sounds").join(sound.id()).join("ding.wav");
        fs::write(stored(AppSound::Mention), b"cut").unwrap();
        fs::remove_file(stored(AppSound::Mute)).unwrap();
        let unusable: HashMap<_, _> = custom.unusable().into_iter().collect();
        let expected = [
            (AppSound::Mention, AudioFailure::Damaged),
            (AppSound::Mute, AudioFailure::Unreadable),
        ];
        assert_eq!(unusable, HashMap::from(expected));
        assert!(custom.load(AppSound::Message).is_some());
        assert!(custom.load(AppSound::Mention).is_none());
    }

    #[test]
    fn says_why_a_file_cannot_be_used() {
        let dir = tempfile::tempdir().unwrap();
        let custom = CustomSounds::new(dir.path());
        let error = |name: &str, bytes: Vec<u8>| {
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            format!("{:#}", custom.set(AppSound::Mention, &path).unwrap_err())
        };

        assert_eq!(
            error("notes.txt", b"hello".to_vec()),
            "not an audio file for an app sound"
        );
        assert_eq!(
            error("big.wav", vec![0; MAX_CUSTOM_SOUND_BYTES as usize + 1]),
            "larger than 800 KB"
        );
        assert!(
            error("broken.mp3", b"not audio".to_vec()).starts_with("the file cannot be used: ")
        );
        // 31 seconds at 8 kHz fit in 800 KB but are too long.
        assert!(error("long.wav", wav(8_000, 8_000 * 31)).contains("30 seconds"));
        assert_eq!(custom.name(AppSound::Mention), None);
    }
}
