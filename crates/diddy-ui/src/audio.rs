//! Shared access to audio from GPUI views and event handlers.

use std::path::Path;

pub use diddy_audio::{AppSound, AudioConfig, AudioPlayer, Clip, ClipId, PcmClip, Soundboard};
use gpui::Global;

pub struct Audio {
    pub player: AudioPlayer,
    pub soundboard: Soundboard,
}

impl Audio {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            player: AudioPlayer::default(),
            soundboard: Soundboard::new(data_dir),
        }
    }
}

impl Global for Audio {}
