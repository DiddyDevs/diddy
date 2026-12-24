use std::io::{Cursor, ErrorKind};

use anyhow::{Context, Result, ensure};
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::probe::Hint;
use symphonia::default::{get_codecs, get_probe};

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
    let input = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut format = get_probe()
        .format(&hint, input, &options, &Default::default())?
        .format;
    let track = format.default_track().context("no audio track")?;
    let track_id = track.id;
    let mut decoder = get_codecs().make(&track.codec_params, &Default::default())?;
    let mut spec: Option<SignalSpec> = None;
    let mut samples = Vec::new();
    let mut left_out = false;
    let mut sample_buf: Option<(SignalSpec, SampleBuffer<f32>)> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        };
        if packet.track_id() != track_id {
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
        let current = *audio.spec();
        check_format(current.rate, current.channels.count())?;
        ensure!(
            *spec.get_or_insert(current) == current,
            "audio sample rate or channels changed within the clip"
        );
        let channels = current.channels.count();
        let room = max_frames(current.rate, channels, max_seconds) - samples.len() / channels;
        let too_long = audio.frames() > room;
        ensure!(
            !too_long || mode == Mode::Cut,
            "clips must be at most {max_seconds} seconds"
        );
        let needed_samples = audio.frames() * channels;
        let buffer = match sample_buf.as_mut() {
            Some((prev_spec, buf)) if *prev_spec == current && buf.capacity() >= needed_samples => {
                buf
            }
            _ => {
                let buf = SampleBuffer::<f32>::new(audio.frames() as u64, current);
                &mut sample_buf.insert((current, buf)).1
            }
        };
        buffer.copy_interleaved_ref(audio);
        let kept = buffer.samples().iter().take(room.saturating_mul(channels));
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
        sample_rate: spec.rate,
        channels: spec.channels.count() as u16,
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
