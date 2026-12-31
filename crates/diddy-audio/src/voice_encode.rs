use anyhow::{Context, Result};
use opus_pure::{Application, MAX_PACKET_BYTES, OggOpusWriter, OpusEncoder, OpusHead};

/// The rate everything is encoded at (Opus' native rate).
pub const SAMPLE_RATE: u32 = 48_000;
/// 20 ms per Opus packet.
const FRAME: usize = SAMPLE_RATE as usize / 50;
/// Element records voice messages at 24 kb/s, which is plenty for speech.
const BITRATE: i32 = 24_000;
pub const LEVEL_WINDOW: usize = SAMPLE_RATE as usize / 10;
/// The MIME type of what [`OggOpusStream::finish`] returns.
pub const MIME_TYPE: &str = "audio/ogg";

/// Linear-interpolating resampler for one channel, fed in chunks of any size.
/// Good enough for speech from the usual 44.1/48 kHz microphones.
#[derive(Debug)]
#[cfg(not(target_family = "wasm"))]
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Position of the next output in the current chunk; -1..0 means between
    /// the previous chunk's last sample and this chunk's first.
    pos: f64,
    prev: f32,
}

#[cfg(not(target_family = "wasm"))]
impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            step: f64::from(from.max(1)) / f64::from(to.max(1)),
            pos: 0.0,
            prev: 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if (self.step - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            return;
        }
        let len = input.len() as f64;
        while self.pos < len - 1.0 {
            let index = self.pos.floor();
            let frac = (self.pos - index) as f32;
            let a = if index < 0.0 {
                self.prev
            } else {
                input[index as usize]
            };
            let b = input[(index + 1.0) as usize];
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= len;
        self.prev = input[input.len() - 1];
    }
}

/// Copies only one channel of an interleaved multi-channel route, otherwise
/// averages every channel.
pub fn downmix_selected(
    samples: &[f32],
    channels: usize,
    selected: Option<usize>,
    out: &mut Vec<f32>,
) {
    let channels = channels.max(1);
    if let Some(index) = selected.filter(|&index| index < channels) {
        out.extend(samples.chunks_exact(channels).map(|frame| frame[index]));
    } else {
        out.extend(
            samples
                .chunks(channels)
                .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32),
        );
    }
}

/// The peak of every [`LEVEL_WINDOW`] samples, 0..1.
#[derive(Debug, Default)]
pub struct LevelMeter {
    peak: f32,
    count: usize,
}

impl LevelMeter {
    pub fn push(&mut self, samples: &[f32], levels: &mut Vec<f32>) {
        for sample in samples {
            let value = if sample.is_finite() {
                sample.abs()
            } else {
                0.0
            };
            self.peak = self.peak.max(value.min(1.0));
            self.count += 1;
            if self.count == LEVEL_WINDOW {
                levels.push(self.peak);
                self.peak = 0.0;
                self.count = 0;
            }
        }
    }
}

/// Encodes mono 48 kHz audio to an in-memory Ogg/Opus file as it arrives,
/// so a long recording never holds its raw samples.
pub struct OggOpusStream {
    encoder: OpusEncoder,
    writer: OggOpusWriter<Vec<u8>>,
    pre_skip: u64,
    /// Samples not yet a whole frame.
    pending: Vec<f32>,
    /// The newest packet, held back because the last one of the file needs
    /// its duration trimmed.
    held: Option<Vec<u8>>,
    packet: Vec<u8>,
    frames: u64,
    samples: u64,
}

impl OggOpusStream {
    pub fn new() -> Result<Self> {
        let mut encoder = OpusEncoder::new(SAMPLE_RATE as i32, 1, Application::Voip)
            .context("could not set up the Opus encoder")?;
        encoder.bitrate_bps = BITRATE;
        let head = OpusHead::for_encoder(&encoder, SAMPLE_RATE);
        let pre_skip = u64::from(head.pre_skip);
        let writer = OggOpusWriter::new(Vec::new(), head).context("could not start the file")?;
        Ok(Self {
            encoder,
            writer,
            pre_skip,
            pending: Vec::with_capacity(FRAME),
            held: None,
            packet: vec![0; MAX_PACKET_BYTES],
            frames: 0,
            samples: 0,
        })
    }

    /// Samples taken so far.
    pub fn samples(&self) -> u64 {
        self.samples
    }

    pub fn push(&mut self, samples: &[f32]) -> Result<()> {
        self.samples += samples.len() as u64;
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (FRAME - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.pending.len() == FRAME {
                self.encode_pending()?;
            }
        }
        Ok(())
    }

    fn encode_pending(&mut self) -> Result<()> {
        self.pending.resize(FRAME, 0.0);
        let size = self
            .encoder
            .encode(&self.pending, FRAME, &mut self.packet)
            .context("encoding the recording failed")?;
        self.pending.clear();
        self.frames += 1;
        if let Some(previous) = self.held.replace(self.packet[..size].to_vec()) {
            self.writer.write_packet(&previous)?;
        }
        Ok(())
    }

    /// Flushes the encoder and returns the file. The encoder runs `pre_skip`
    /// samples behind, so silence is fed until all audio is out, and the last
    /// packet is trimmed to end exactly where the audio does (RFC 7845 §4.4).
    pub fn finish(mut self) -> Result<Vec<u8>> {
        let needed = (self.samples + self.pre_skip).div_ceil(FRAME as u64);
        while self.frames < needed.max(1) {
            self.encode_pending()?;
        }
        let final_granule = self.pre_skip + self.samples;
        if let Some(last) = self.held.take() {
            let written = u64::try_from(self.writer.granule()).unwrap_or(0);
            let duration = final_granule.saturating_sub(written).clamp(1, FRAME as u64);
            self.writer
                .write_packet_with_duration(&last, duration as u32)?;
        }
        Ok(self.writer.finish()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::{MAX_PACKET_SAMPLES, OggOpusReader, Trim};

    fn tone(len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin() * 0.5)
            .collect()
    }

    /// Decodes a file and returns the number of samples a player plays.
    fn decoded_len(bytes: &[u8]) -> usize {
        let mut reader = OggOpusReader::new(bytes).unwrap();
        let mut decoder = reader.head().decoder(SAMPLE_RATE as i32).unwrap();
        let mut trim = Trim::new(reader.head(), SAMPLE_RATE as i32, 1).unwrap();
        let mut block = vec![0.0f32; MAX_PACKET_SAMPLES];
        let mut total = 0;
        for packet in reader.packets() {
            let packet = packet.unwrap();
            let n = decoder
                .decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)
                .unwrap();
            total += trim.keep(&packet, &block[..n]).len();
        }
        total
    }

    #[test]
    fn encoded_file_plays_exactly_the_recorded_length() {
        for len in [0, 1, FRAME - 1, FRAME, 3 * FRAME + 17, SAMPLE_RATE as usize] {
            let mut stream = OggOpusStream::new().unwrap();
            // Pushed in uneven chunks, like a sound card delivers them.
            for chunk in tone(len).chunks(441) {
                stream.push(chunk).unwrap();
            }
            assert_eq!(stream.samples(), len as u64);
            let bytes = stream.finish().unwrap();
            assert_eq!(&bytes[..4], b"OggS");
            assert_eq!(decoded_len(&bytes), len, "length {len}");
        }
    }

    #[test]
    fn speech_bitrate_keeps_files_small() {
        let mut stream = OggOpusStream::new().unwrap();
        stream.push(&tone(5 * SAMPLE_RATE as usize)).unwrap();
        let bytes = stream.finish().unwrap();
        // 24 kb/s for 5 s is 15 kB; allow for headers and VBR.
        assert!(bytes.len() < 30_000, "{} bytes", bytes.len());
    }

    #[test]
    fn resampling_keeps_the_duration() {
        let mut resampler = Resampler::new(44_100, SAMPLE_RATE);
        let mut out = Vec::new();
        for chunk in vec![0.25f32; 44_100].chunks(512) {
            resampler.process(chunk, &mut out);
        }
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
        assert!(out.iter().skip(1).all(|s| (s - 0.25).abs() < 1e-6));
    }

    #[test]
    fn resampling_interpolates_across_chunks() {
        let mut resampler = Resampler::new(2, 4);
        let mut out = Vec::new();
        resampler.process(&[0.0, 1.0], &mut out);
        resampler.process(&[2.0, 3.0], &mut out);
        assert_eq!(out, vec![0.0, 0.5, 1.0, 1.5, 2.0, 2.5]);
    }

    #[test]
    fn same_rate_passes_through() {
        let mut resampler = Resampler::new(SAMPLE_RATE, SAMPLE_RATE);
        let mut out = Vec::new();
        resampler.process(&[0.1, 0.2], &mut out);
        assert_eq!(out, vec![0.1, 0.2]);
    }

    #[test]
    fn downmix_averages_channels() {
        let mut out = Vec::new();
        downmix_selected(&[1.0, 0.0, -0.5, 0.5], 2, None, &mut out);
        assert_eq!(out, vec![0.5, 0.0]);
    }

    #[test]
    fn selected_downmix_takes_only_the_chosen_channel() {
        let mut out = Vec::new();
        downmix_selected(&[1.0, 20.0, 3.0, 40.0], 2, Some(1), &mut out);
        assert_eq!(out, vec![20.0, 40.0]);
        out.clear();
        downmix_selected(&[1.0, 40.0], 2, None, &mut out);
        assert_eq!(out, vec![20.5]);
    }

    #[test]
    fn meter_reports_one_peak_per_window() {
        let mut meter = LevelMeter::default();
        let mut levels = Vec::new();
        let mut samples = vec![0.1f32; LEVEL_WINDOW * 2 + 10];
        samples[3] = -0.8;
        samples[LEVEL_WINDOW + 5] = 2.0;
        meter.push(&samples, &mut levels);
        assert_eq!(levels, vec![0.8, 1.0]);
    }
}
