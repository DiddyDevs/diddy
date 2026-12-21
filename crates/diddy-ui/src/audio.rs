//! Shared access to audio from GPUI views and event handlers.

use std::path::Path;

use anyhow::{Context as _, Result, anyhow};
pub use diddy_audio::{
    AppSound, AudioConfig, AudioPlayer, Clip, ClipId, CustomSounds, PcmClip, Soundboard,
};
use diddy_core::ClipAudio;
use diddy_core::settings::{CallDeviceKind, Settings};
use gpui::{App, BorrowAppContext as _, Global, PathPromptOptions, Task};

/// What can be imported, shown next to the "Add sound" buttons. The limits are
/// the library's.
pub const CLIP_FORMATS: &str =
    diddy_i18n::t_mark!("WAV, MP3, FLAC or Ogg, up to 20 seconds and 8 MB.");

/// Which sounds the settings let play. "Notification Sound" off silences the
/// sounds of arriving messages whatever their own switches say.
pub fn config_for(settings: &Settings) -> AudioConfig {
    let mut config = AudioConfig {
        volume: settings.sound_volume,
        ..AudioConfig::default()
    };
    for sound in AppSound::ALL {
        let message_sound = matches!(
            sound,
            AppSound::Message | AppSound::Mention | AppSound::Notification
        );
        let enabled =
            settings.sound_enabled(sound.id()) && (settings.notification_sounds || !message_sound);
        config.set_enabled(sound, enabled);
    }
    config
}

/// Decodes a clip for the call; `local_volume` is how loud we hear it. Reads
/// the file, so call it off the UI thread.
pub fn clip_audio(soundboard: &Soundboard, id: ClipId, local_volume: u8) -> Result<ClipAudio> {
    let (pcm, volume) = soundboard.decode_for_call(id)?;
    Ok(ClipAudio {
        samples: pcm.samples,
        channels: pcm.channels,
        sample_rate: pcm.sample_rate,
        volume,
        local_volume,
    })
}

/// Asks for audio files and copies them into the library. Cancelling the
/// dialog is no error. Every file is tried; the first failure is reported.
pub fn import_clips(soundboard: Soundboard, cx: &mut App) -> Task<Result<()>> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(diddy_i18n::t!("Add sound").into()),
    });
    cx.spawn(async move |cx| {
        let paths = paths
            .await
            .context(diddy_i18n::t!("Could not open the file picker."))??
            .unwrap_or_default();
        cx.background_executor()
            .spawn(async move {
                let mut failed = None;
                for path in paths {
                    if let Err(error) = soundboard.import(&path) {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        failed.get_or_insert_with(|| anyhow!("{name}: {error:#}"));
                    }
                }
                failed.map_or(Ok(()), Err)
            })
            .await
    })
}

/// Tells whoever shows the soundboard (observers of [`Audio`]) to read the
/// library again.
pub fn library_changed(cx: &mut App) {
    if cx.has_global::<Audio>() {
        cx.update_global::<Audio, _>(|_, _| {});
    }
}

/// Says so when another microphone has been picked.
pub fn device_changed(kind: CallDeviceKind, cx: &App) {
    if kind == CallDeviceKind::Microphone
        && let Some(audio) = cx.try_global::<Audio>()
    {
        audio.player.play(AppSound::MicrophoneChanged);
    }
}

pub struct Audio {
    pub player: AudioPlayer,
    pub soundboard: Soundboard,
    /// Own files that replace app sounds on this device.
    pub custom_sounds: CustomSounds,
}

impl Audio {
    pub fn new(data_dir: &Path) -> Self {
        let player = AudioPlayer::default();
        let custom_sounds = CustomSounds::new(data_dir);
        player.set_custom_sounds(custom_sounds.clone());
        Self {
            player,
            soundboard: Soundboard::new(data_dir),
            custom_sounds,
        }
    }
}

impl Global for Audio {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_follow_their_switches_and_the_notification_sound() {
        let mut settings = Settings::default();
        settings.set_sound_enabled(AppSound::CallRinging.id(), false);
        let config = config_for(&settings);
        assert!(config.is_enabled(AppSound::Message));
        assert!(!config.is_enabled(AppSound::CallRinging));
        assert!(!config.is_enabled(AppSound::Invitation));

        settings.sound_volume = 40;
        assert_eq!(config_for(&settings).volume, 40);

        settings.notification_sounds = false;
        let config = config_for(&settings);
        assert!(!config.is_enabled(AppSound::Message));
        assert!(!config.is_enabled(AppSound::Mention));
        assert!(!config.is_enabled(AppSound::Notification));
        assert!(config.is_enabled(AppSound::CallJoin));
    }
}
