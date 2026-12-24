//! The sound of the other apps as the extension sends it, turned into the call's: 48 kHz, stereo,
//! in blocks of 10 ms. A message is the format (40 bytes, as in `AudioStreamBasicDescription`, the
//! highest byte first) and then the samples.

use crate::pcm::SAMPLE_RATE;
use crate::system_audio::BLOCK_SAMPLES;

const HEADER: usize = 40;
const LINEAR_PCM: u32 = 0x6C70_636D; // "lpcm"
const IS_FLOAT: u32 = 1;
const IS_BIG_ENDIAN: u32 = 1 << 1;
const IS_PLANAR: u32 = 1 << 5;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Format {
    rate: f64,
    flags: u32,
    channels: usize,
    bits: u32,
    frames: usize,
}

impl Format {
    /// The format and the samples after it, if there are as many as it says.
    fn read(payload: &[u8]) -> Option<(Self, &[u8])> {
        let (head, samples) = payload.split_at_checked(HEADER)?;
        let word = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
        let format = Self {
            rate: f64::from_be_bytes(head[..8].try_into().ok()?),
            flags: word(12)?,
            channels: word(28)? as usize,
            bits: word(32)?,
            frames: word(36)? as usize,
        };
        let sane = word(8)? == LINEAR_PCM
            && (8_000. ..=192_000.).contains(&format.rate)
            && (1..=8).contains(&format.channels)
            && matches!(
                (format.is(IS_FLOAT), format.bits),
                (false, 16) | (false, 32) | (true, 32)
            );
        let needed = format
            .frames
            .checked_mul(format.channels)?
            .checked_mul(format.bits as usize / 8)?;
        (sane && samples.len() >= needed).then_some((format, samples))
    }

    fn is(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    /// One sample, from -1 to 1.
    fn sample(&self, samples: &[u8], frame: usize, channel: usize) -> f32 {
        let size = self.bits as usize / 8;
        let index = if self.is(IS_PLANAR) {
            // One channel after the other, maybe with a gap in between.
            channel * (samples.len() / self.channels / size) + frame
        } else {
            frame * self.channels + channel
        };
        let Some(bytes) = samples.get(index * size..(index + 1) * size) else {
            return 0.;
        };
        let mut word = [0; 4];
        // In the order of a big-endian number, at the upper end.
        for (to, from) in word.iter_mut().zip(0..size) {
            *to = if self.is(IS_BIG_ENDIAN) {
                bytes[from]
            } else {
                bytes[size - 1 - from]
            };
        }
        let sample = if self.is(IS_FLOAT) {
            f32::from_be_bytes(word)
        } else {
            i32::from_be_bytes(word) as f32 / 2_147_483_648.
        };
        if sample.is_finite() { sample } else { 0. }
    }
}

/// Collects the sound of a recording and hands it on in blocks.
pub struct Sound {
    blocks: async_channel::Sender<Vec<i16>>,
    block: Vec<i16>,
    /// The last frame of the message before, and how far after it the next one of ours is.
    last: [f32; 2],
    position: f64,
}

impl Sound {
    pub fn new(blocks: async_channel::Sender<Vec<i16>>) -> Self {
        Self {
            blocks,
            block: Vec::with_capacity(BLOCK_SAMPLES),
            last: [0.; 2],
            position: 0.,
        }
    }

    pub fn take(&mut self, payload: &[u8]) {
        let Some((format, samples)) = Format::read(payload) else {
            return;
        };
        let right = usize::from(format.channels > 1);
        let step = format.rate / f64::from(SAMPLE_RATE);
        let frame = |index: usize| {
            [
                format.sample(samples, index, 0),
                format.sample(samples, index, right),
            ]
        };
        // Frame 0 is the last one of the message before, so that nothing clicks in between.
        while self.position < format.frames as f64 {
            let before = self.position as usize;
            let part = (self.position - before as f64) as f32;
            let from = before.checked_sub(1).map_or(self.last, frame);
            let to = frame(before);
            for (from, to) in from.into_iter().zip(to) {
                let sample = from + (to - from) * part;
                self.block
                    .push((sample.clamp(-1., 1.) * f32::from(i16::MAX)) as i16);
            }
            if self.block.len() == BLOCK_SAMPLES {
                let block = std::mem::replace(&mut self.block, Vec::with_capacity(BLOCK_SAMPLES));
                // Dropped when the call does not keep up.
                let _ = self.blocks.try_send(block);
            }
            self.position += step;
        }
        self.position -= format.frames as f64;
        if let Some(last) = format.frames.checked_sub(1) {
            self.last = frame(last);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn message(rate: f64, flags: u32, channels: u32, bits: u32, samples: &[u8]) -> Vec<u8> {
        let frame = channels * bits / 8;
        let frames = samples.len() as u32 / frame;
        let mut payload = rate.to_be_bytes().to_vec();
        for word in [LINEAR_PCM, flags, frame, 1, frame, channels, bits, frames] {
            payload.extend_from_slice(&word.to_be_bytes());
        }
        payload.extend_from_slice(samples);
        payload
    }

    /// A steady tone of `frames` frames as an iPhone sends it: 44.1 kHz, 16 bits, stereo, the
    /// higher byte first.
    pub fn tone(frames: usize) -> Vec<u8> {
        let samples: Vec<u8> = (0..frames * 2)
            .flat_map(|index| if index % 2 == 0 { 8192_i16 } else { -8192 }.to_be_bytes())
            .collect();
        message(44_100., 0xE, 2, 16, &samples)
    }

    fn played(messages: &[Vec<u8>]) -> Vec<i16> {
        let (sender, blocks) = async_channel::unbounded();
        let mut sound = Sound::new(sender);
        for message in messages {
            sound.take(message);
        }
        std::iter::from_fn(|| blocks.try_recv().ok())
            .inspect(|block| assert_eq!(block.len(), BLOCK_SAMPLES))
            .flatten()
            .collect()
    }

    #[test]
    fn a_second_stays_a_second_and_left_stays_left() {
        // In pieces of a size that does not fit the rate.
        let out = played(&vec![tone(1023); 43]);
        let seconds = out.len() as f64 / 2. / f64::from(SAMPLE_RATE);
        assert!((seconds - 0.9975).abs() < 0.011, "{seconds}");
        let steady = &out[8..];
        assert!(steady.iter().step_by(2).all(|s| (8180..=8192).contains(s)));
        assert!(
            steady[1..]
                .iter()
                .step_by(2)
                .all(|s| (-8192..=-8180).contains(s))
        );
    }

    #[test]
    fn floats_mono_and_channels_one_after_the_other_are_understood() {
        let floats: Vec<u8> = [0.5_f32; 960]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mono = played(&[message(48_000., IS_FLOAT, 1, 32, &floats)]);
        assert!(
            mono[4..].iter().all(|s| (16_300..=16_384).contains(s)),
            "{:?}",
            &mono[..8]
        );

        let planar: Vec<u8> = (0..1920)
            .flat_map(|index| if index < 960 { 0.25_f32 } else { -0.25 }.to_le_bytes())
            .collect();
        let mut payload = message(48_000., IS_FLOAT | IS_PLANAR, 2, 32, &planar);
        payload[36..40].copy_from_slice(&960_u32.to_be_bytes());
        let stereo = played(&[payload]);
        assert!(stereo[4] > 8000 && stereo[5] < -8000, "{:?}", &stereo[..8]);
    }

    #[test]
    fn nonsense_makes_no_sound() {
        let good = tone(480);
        let mut too_many = good.clone();
        too_many[36..40].copy_from_slice(&u32::MAX.to_be_bytes());
        let mut slow = good.clone();
        slow[..8].copy_from_slice(&0_f64.to_be_bytes());
        for wrong in [&good[..39], &good[..500], &too_many, &slow, &[]] {
            assert!(played(&[wrong.to_vec()]).is_empty());
        }
    }
}
