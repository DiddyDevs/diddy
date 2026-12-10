use std::io::{Cursor, ErrorKind};

use anyhow::{Context, Result, ensure};
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::probe::Hint;
use symphonia::default::{get_codecs, get_probe};

pub(crate) const MAX_SECONDS: usize = 5;

/// Interleaved normalized PCM. Each frame has one sample per channel.
#[derive(Debug)]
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

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let audio = decoder.decode(&packet)?;
        let current = *audio.spec();
        ensure!(
            current.rate > 0 && current.channels.count() > 0,
            "invalid audio format"
        );
        ensure!(
            *spec.get_or_insert(current) == current,
            "audio sample rate or channels changed within the clip"
        );
        let channels = current.channels.count();
        let max_frames = (current.rate as usize).saturating_mul(max_seconds);
        ensure!(
            audio.frames() <= max_frames - samples.len() / channels,
            "clips must be at most {max_seconds} seconds"
        );
        let mut buffer = SampleBuffer::<f32>::new(audio.frames() as u64, current);
        buffer.copy_interleaved_ref(audio);
        samples.extend(buffer.samples().iter().map(|sample| {
            if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }));
    }

    let spec = spec.context("audio track has no samples")?;
    ensure!(!samples.is_empty(), "audio track has no samples");
    Ok(PcmClip {
        sample_rate: spec.rate,
        channels: spec.channels.count() as u16,
        samples,
    })
}
