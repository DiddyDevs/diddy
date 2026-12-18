//! A WAV file as the microphone, for automated call tests (feature
//! `test-control`, env `DIDDY_TEST_AUDIO_INPUT`). Only the parsing is here; the
//! thread that plays it is [`crate::audio::Capture`].

use anyhow::{Result, bail};

use crate::pcm::{Resampler, SAMPLE_RATE, downmix, f32_to_i16, i16_to_f32};

/// Decoded 16-bit PCM, interleaved.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Wav {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Parses a RIFF/WAVE file holding signed 16-bit PCM, mono or stereo.
pub(crate) fn parse(bytes: &[u8]) -> Result<Wav> {
    if bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        bail!("not a RIFF/WAVE file");
    }
    let mut format = None;
    let mut data = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = le32(bytes, at + 4).unwrap_or(0) as usize;
        let body = at + 8;
        // A streamed file may claim more than there is; take what is there.
        let end = body.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " => format = Some(&bytes[body..end]),
            b"data" => data = Some(&bytes[body..end]),
            _ => {}
        }
        // Chunks are padded to an even size.
        at = end + (size & 1);
    }
    let (Some(format), Some(data)) = (format, data) else {
        bail!("the WAV file has no fmt or data chunk");
    };
    let (Some(tag), Some(channels), Some(rate), Some(bits)) = (
        le16(format, 0),
        le16(format, 2),
        le32(format, 4),
        le16(format, 14),
    ) else {
        bail!("the WAV fmt chunk is truncated");
    };
    // 1 is PCM, 0xFFFE is "extensible", which carries the real tag inside.
    let pcm = tag == 1 || (tag == 0xFFFE && le16(format, 24) == Some(1));
    if !pcm || bits != 16 {
        bail!("the WAV file must be signed 16-bit PCM (tag {tag}, {bits} bits)");
    }
    if !(1..=2).contains(&channels) || rate == 0 {
        bail!("the WAV file must be mono or stereo ({channels} channels, {rate} Hz)");
    }
    let samples: Vec<i16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect();
    if samples.len() < usize::from(channels) {
        bail!("the WAV file holds no audio");
    }
    Ok(Wav {
        rate,
        channels,
        samples,
    })
}

/// The whole file as 48 kHz mono, ready to be cut into 10 ms frames.
pub(crate) fn to_call_audio(wav: &Wav) -> Vec<i16> {
    let floats: Vec<f32> = wav.samples.iter().copied().map(i16_to_f32).collect();
    let (mut mono, mut resampled) = (Vec::new(), Vec::new());
    downmix(&floats, usize::from(wav.channels), &mut mono);
    Resampler::new(wav.rate, SAMPLE_RATE).process(&mono, &mut resampled);
    resampled.into_iter().map(f32_to_i16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, channels: u16, bits: u16, tag: u16, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16_u32.to_le_bytes());
        out.extend(tag.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(bits.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn parses_mono_and_stereo_s16() {
        let parsed = parse(&wav(48_000, 1, 16, 1, &[1, -2, 3])).expect("mono");
        assert_eq!((parsed.rate, parsed.channels), (48_000, 1));
        assert_eq!(parsed.samples, [1, -2, 3]);
        let stereo = parse(&wav(44_100, 2, 16, 1, &[1, 2, 3, 4])).expect("stereo");
        assert_eq!(stereo.channels, 2);
    }

    #[test]
    fn skips_unknown_chunks_and_tolerates_a_short_data_chunk() {
        let mut bytes = wav(48_000, 1, 16, 1, &[5, 6, 7, 8]);
        // Claim more data than there is.
        let at = bytes.len() - 8 - 4;
        bytes[at..at + 4].copy_from_slice(&1000_u32.to_le_bytes());
        assert_eq!(parse(&bytes).expect("short").samples, [5, 6, 7, 8]);
        // An odd-sized chunk (with its pad byte) before fmt.
        let mut list = b"RIFF\0\0\0\0WAVELIST".to_vec();
        list.extend(3_u32.to_le_bytes());
        list.extend([1, 2, 3, 0]);
        list.extend(&wav(48_000, 1, 16, 1, &[9, 9])[12..]);
        assert_eq!(parse(&list).expect("list chunk").samples, [9, 9]);
    }

    #[test]
    fn rejects_what_it_cannot_play() {
        assert!(parse(b"nonsense").is_err());
        assert!(parse(&wav(48_000, 1, 8, 1, &[1])).is_err());
        assert!(parse(&wav(48_000, 1, 16, 3, &[1])).is_err());
        assert!(parse(&wav(48_000, 6, 16, 1, &[1; 6])).is_err());
        assert!(parse(&wav(48_000, 1, 16, 1, &[])).is_err());
    }

    #[test]
    fn call_audio_is_48k_mono() {
        let same = Wav {
            rate: 48_000,
            channels: 2,
            samples: vec![1000, 3000, 1000, 3000],
        };
        assert_eq!(to_call_audio(&same).len(), 2);
        let slow = Wav {
            rate: 24_000,
            channels: 1,
            samples: vec![100; 240],
        };
        let out = to_call_audio(&slow);
        assert!((out.len() as i64 - 480).abs() <= 2, "{}", out.len());
    }
}
