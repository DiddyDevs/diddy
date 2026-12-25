//! The sounds of the app as files for the notifications of a phone, which the system plays while
//! the app is in the background.

use anyhow::{Result, ensure};

use crate::decode::PcmClip;
use crate::{AppSound, CustomSounds, synthesis};

/// iOS plays its own sound instead of one that lasts 30 seconds or more.
const LONGEST_SECONDS: usize = 29;

/// `sound` as a WAV file at `volume` percent: the user's own one if there is one. Ringing fills
/// the time a notification has. Reads a file, so call it off the UI thread.
pub fn notification_wav(sound: AppSound, custom: &CustomSounds, volume: u8) -> Result<Vec<u8>> {
    let clip = custom.load(sound).unwrap_or_else(|| synthesis::clip(sound));
    wav(&clip, sound.repeats(), volume)
}

fn wav(clip: &PcmClip, repeats: bool, volume: u8) -> Result<Vec<u8>> {
    ensure!(!clip.samples.is_empty(), "the sound is empty");
    let longest = clip.sample_rate as usize * usize::from(clip.channels) * LONGEST_SECONDS;
    let length = if repeats {
        // Only whole rings.
        let rings = longest / clip.samples.len();
        if rings == 0 {
            longest
        } else {
            rings * clip.samples.len()
        }
    } else {
        clip.samples.len().min(longest)
    };
    let gain = f32::from(volume.min(100)) / 100. * f32::from(i16::MAX);
    let bytes = u32::try_from(length * 2)?;
    let rate = clip.sample_rate;
    let frame = clip.channels * 2;
    let mut file = Vec::with_capacity(44 + length * 2);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + bytes).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    file.extend_from_slice(&16u32.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&clip.channels.to_le_bytes());
    file.extend_from_slice(&rate.to_le_bytes());
    file.extend_from_slice(&(rate * u32::from(frame)).to_le_bytes());
    file.extend_from_slice(&frame.to_le_bytes());
    file.extend_from_slice(&16u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&bytes.to_le_bytes());
    for sample in clip.samples.iter().cycle().take(length) {
        file.extend_from_slice(&((sample.clamp(-1., 1.) * gain) as i16).to_le_bytes());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(file: &[u8]) -> f32 {
        let clip = crate::decode::decode_up_to(file.to_vec(), "wav", 60).unwrap();
        clip.samples.len() as f32 / f32::from(clip.channels) / clip.sample_rate as f32
    }

    #[test]
    fn ringing_fills_the_time_of_a_notification_with_whole_rings() {
        let none = CustomSounds::new("no such directory");
        let ring = notification_wav(AppSound::CallRinging, &none, 100).unwrap();
        let length = seconds(&ring);
        assert!((27. ..30.).contains(&length), "{length}");
        assert!((length / 1.655).fract() < 0.001);
        let message = notification_wav(AppSound::Message, &none, 100).unwrap();
        assert!((seconds(&message) - 0.162).abs() < 0.001);
    }

    #[test]
    fn a_long_sound_of_the_user_is_cut_and_the_volume_kept() {
        let clip = PcmClip {
            sample_rate: 1000,
            channels: 2,
            samples: vec![1.; 80_000],
        };
        for repeats in [true, false] {
            let file = wav(&clip, repeats, 50).unwrap();
            assert_eq!(file.len(), 44 + 29 * 1000 * 2 * 2);
            let sample = i16::from_le_bytes([file[44], file[45]]);
            assert_eq!(sample, i16::MAX / 2);
        }
    }
}
