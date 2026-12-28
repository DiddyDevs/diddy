use std::io::{Cursor, ErrorKind};

use anyhow::{Context, Result, ensure};
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::default::{get_codecs, get_probe};

use crate::AudioFailure;

/// The longest a soundboard clip may be.
pub(crate) const MAX_SECONDS: usize = 20;

/// The highest sample rate taken, above that of any real recording. What a file claims here decides
/// how much is buffered for a stretch of time.
const MAX_RATE: u32 = 384_000;

/// Refuses a format that no decoded sound has.
pub(crate) fn check_format(rate: u32, channels: usize) -> Result<()> {
    ensure!(
        (1..=MAX_RATE).contains(&rate) && channels > 0,
        "invalid audio format"
    );
    Ok(())
}

/// The most frames of a clip: `max_seconds` at its rate, but never more samples than that many
/// seconds of stereo at [`MAX_RATE`], however many channels it has.
fn max_frames(rate: u32, channels: usize, max_seconds: usize) -> usize {
    let by_time = (rate as usize).saturating_mul(max_seconds);
    let by_samples = (MAX_RATE as usize * 2).saturating_mul(max_seconds) / channels.max(1);
    by_time.min(by_samples)
}

/// Interleaved normalized PCM. Each frame has one sample per channel.
#[derive(Clone, Debug)]
pub struct PcmClip {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl PcmClip {
    pub(crate) fn duration_ms(&self) -> u64 {
        let frames = self.samples.len() as u64 / u64::from(self.channels);
        (frames * 1000).div_ceil(u64::from(self.sample_rate))
    }
}

pub(crate) fn decode(bytes: Vec<u8>, extension: &str) -> Result<PcmClip> {
    decode_up_to(bytes, extension, MAX_SECONDS)
}

/// Like [`decode`], with another length limit.
pub(crate) fn decode_up_to(bytes: Vec<u8>, extension: &str, max_seconds: usize) -> Result<PcmClip> {
    read(bytes, extension, max_seconds, Mode::Strict).map(|(pcm, _)| pcm)
}

/// The first `max_seconds` of a file from the web, skipping damaged packets
/// as players do. Also says whether anything of the file was left out.
pub(crate) fn decode_start(
    bytes: Vec<u8>,
    extension: &str,
    max_seconds: usize,
) -> Result<(PcmClip, bool)> {
    read(bytes, extension, max_seconds, Mode::Cut)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// A file that is too long or damaged is an error.
    Strict,
    /// What is too long or damaged is left out.
    Cut,
}

fn read(
    bytes: Vec<u8>,
    extension: &str,
    max_seconds: usize,
    mode: Mode,
) -> Result<(PcmClip, bool)> {
    let source = crate::mp4::Sound::of(Box::new(Cursor::new(bytes.as_slice())))?;
    let input = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let mut format = get_probe().probe(
        &hint,
        input,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    if format.format_info().short_name == "isomp4" {
        crate::mp4::check(&bytes)?;
    }
    let track = format
        .default_track(TrackType::Audio)
        .context("no audio track")?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("this audio codec is not supported")?;
    let mut decoder = get_codecs()
        .make_audio_decoder(params, &Default::default())
        .context("this audio codec is not supported")?;
    let mut spec: Option<(u32, usize)> = None;
    let mut samples = Vec::new();
    let mut left_out = false;
    let mut scratch = Vec::<f32>::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        };
        if packet.track_id != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(audio) => audio,
            Err(Error::DecodeError(error)) if mode == Mode::Cut => {
                tracing::debug!(%error, "skipping a damaged audio packet");
                left_out = true;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        // Trimming the padding of an MP3 can leave a packet without frames,
        // which symphonia panics on when copying it.
        if audio.frames() == 0 {
            continue;
        }
        let current = (audio.spec().rate(), audio.spec().channels().count());
        check_format(current.0, current.1)?;
        ensure!(
            *spec.get_or_insert(current) == current,
            "audio sample rate or channels changed within the clip"
        );
        let (rate, channels) = current;
        let room = max_frames(rate, channels, max_seconds) - samples.len() / channels;
        let too_long = audio.frames() > room;
        ensure!(
            !too_long || mode == Mode::Cut,
            AudioFailure::TooLong {
                seconds: max_seconds
            }
        );
        scratch.clear();
        audio.copy_to_vec_interleaved::<f32>(&mut scratch);
        let kept = scratch.iter().take(room.saturating_mul(channels));
        samples.extend(kept.map(|sample| {
            if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }));
        if too_long {
            left_out = true;
            break;
        }
    }

    let spec = spec.context("audio track has no samples")?;
    ensure!(!samples.is_empty(), "audio track has no samples");
    let pcm = PcmClip {
        sample_rate: spec.0,
        channels: spec.1 as u16,
        samples,
    };
    Ok((pcm, left_out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_clip_counts_samples_as_well_as_seconds() {
        assert_eq!(max_frames(48_000, 2, 20), 960_000);
        assert_eq!(max_frames(MAX_RATE, 2, 20), 20 * MAX_RATE as usize);
        // Many channels at a high rate: by samples, not by time.
        assert_eq!(max_frames(MAX_RATE, 8, 20), 5 * MAX_RATE as usize);
    }

    #[test]
    fn only_rates_of_real_sound_are_taken() {
        assert!(check_format(8_000, 1).is_ok());
        assert!(check_format(MAX_RATE, 2).is_ok());
        assert!(check_format(MAX_RATE + 1, 2).is_err());
        assert!(check_format(0, 2).is_err());
        assert!(check_format(48_000, 0).is_err());
    }
}
