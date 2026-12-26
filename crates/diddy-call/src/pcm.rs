//! Sample handling between the sound devices and the call: downmixing,
//! resampling, cutting into the 10 ms frames the SDK and the echo canceller
//! work in, and mixing the other participants for playback.
//!
//! The SDK speaks 48 kHz mono `i16`; devices speak whatever they like. All
//! conversions live here as plain functions so they are unit tested without
//! audio hardware.

use std::collections::{HashMap, VecDeque};

/// What the call carries.
pub const SAMPLE_RATE: u32 = 48_000;
/// 10 ms at [`SAMPLE_RATE`]: the unit the echo canceller processes.
pub const FRAME_SAMPLES: usize = 480;
/// Playback queue limit per participant. Past this, the oldest audio is
/// dropped so a stalled output device cannot grow memory or delay.
pub const MAX_BUFFERED_SAMPLES: usize = SAMPLE_RATE as usize / 5;

pub fn f32_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1., 1.) * f32::from(i16::MAX)) as i16
}

pub fn i16_to_f32(sample: i16) -> f32 {
    f32::from(sample) / f32::from(i16::MAX)
}

/// Widens 16-bit samples to floats in the same range (not -1..1), which is what
/// RNNoise takes. Stops at the shorter slice.
pub fn i16_to_pcm_f32(samples: &[i16], out: &mut [f32]) {
    for (out, &sample) in out.iter_mut().zip(samples) {
        *out = f32::from(sample);
    }
}

/// The way back from [`i16_to_pcm_f32`]: rounds and clamps to the 16-bit range.
pub fn pcm_f32_to_i16(samples: &[f32], out: &mut [i16]) {
    for (out, &sample) in out.iter_mut().zip(samples) {
        *out = sample
            .round()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
    }
}

/// The playback queue of `member`'s shared sound, apart from their voice. A
/// member ID never contains a zero byte.
pub fn screen_share_queue(member: &str) -> String {
    format!("{member}\0screen")
}

/// Averages interleaved channels into one.
pub fn downmix(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels <= 1 {
        out.extend_from_slice(interleaved);
        return;
    }
    out.extend(
        interleaved
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32),
    );
}

/// Streaming linear resampler for mono audio.
///
/// Linear interpolation is not hi-fi, but voice at 16 to 48 kHz is fine with
/// it and the state carried between buffers keeps the stream gapless.
#[derive(Debug)]
pub struct Resampler {
    /// Input samples consumed per output sample.
    step: f64,
    /// Position of the next output sample, counted from `previous`.
    position: f64,
    /// Last sample of the previous buffer (index 0 of the virtual input).
    previous: f32,
    primed: bool,
    passthrough: bool,
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self {
            step: f64::from(from_rate) / f64::from(to_rate.max(1)),
            position: 0.,
            previous: 0.,
            primed: false,
            passthrough: from_rate == to_rate,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        if input.is_empty() {
            return;
        }
        if !self.primed {
            // Start flat instead of ramping up from silence (a click).
            self.previous = input[0];
            self.primed = true;
        }
        // Virtual input: `previous` followed by the new samples.
        let at = |index: usize| {
            if index == 0 {
                self.previous
            } else {
                input[index - 1]
            }
        };
        let last = input.len();
        let mut position = self.position;
        while position < last as f64 {
            let index = position as usize;
            let fraction = (position - index as f64) as f32;
            let (a, b) = (at(index), at(index + 1));
            out.push(a + (b - a) * fraction);
            position += self.step;
        }
        self.position = position - last as f64;
        self.previous = input[last - 1];
    }
}

/// Collects samples and hands out whole [`FRAME_SAMPLES`] frames.
#[derive(Debug, Default)]
pub struct Chunker {
    pending: Vec<f32>,
}

impl Chunker {
    pub fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
    }

    /// The next complete frame as `i16`, if there is one.
    pub fn next_frame(&mut self) -> Option<Vec<i16>> {
        if self.pending.len() < FRAME_SAMPLES {
            return None;
        }
        let frame = self
            .pending
            .drain(..FRAME_SAMPLES)
            .map(f32_to_i16)
            .collect();
        Some(frame)
    }
}

/// Sums the participants' audio into one stream for the speakers.
#[derive(Debug)]
pub struct Mixer {
    queues: HashMap<String, VecDeque<f32>>,
    /// Volume per member for this device only, 0 to 1; 1 where unset.
    gains: HashMap<String, f32>,
    /// How loud the whole call plays on this device, 0 to 1.
    volume: f32,
    deafened: bool,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            queues: HashMap::new(),
            gains: HashMap::new(),
            volume: 1.,
            deafened: false,
        }
    }
}

impl Mixer {
    /// Queues mono 48 kHz samples from `member`.
    pub fn push(&mut self, member: &str, samples: &[f32]) {
        if self.deafened {
            return;
        }
        let queue = self.queues.entry(member.to_owned()).or_default();
        queue.extend(samples);
        let excess = queue.len().saturating_sub(MAX_BUFFERED_SAMPLES);
        queue.drain(..excess);
    }

    pub fn remove(&mut self, member: &str) {
        self.queues.remove(member);
    }

    /// Plays `member` at `gain` (0 mutes, 1 is as sent), for us only. Kept
    /// while the member's stream comes and goes.
    pub fn set_gain(&mut self, member: &str, gain: f32) {
        let gain = clamp_volume(gain);
        if gain >= 1. {
            self.gains.remove(member);
        } else {
            self.gains.insert(member.to_owned(), gain);
        }
    }

    /// Plays everything at `volume`, on top of the gain of each member.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = clamp_volume(volume);
    }

    /// Deafening drops what is queued and ignores new audio.
    pub fn set_deafened(&mut self, deafened: bool) {
        self.deafened = deafened;
        if deafened {
            self.queues.clear();
        }
    }

    /// Fills `out` with the sum of all queues; silence where they ran dry.
    pub fn mix(&mut self, out: &mut [f32]) {
        out.fill(0.);
        for (member, queue) in &mut self.queues {
            let gain = self.gains.get(member).copied().unwrap_or(1.);
            for slot in out.iter_mut() {
                match queue.pop_front() {
                    Some(sample) => *slot += sample * gain,
                    None => break,
                }
            }
        }
        for sample in out.iter_mut() {
            // Clamped first: turned down, a loud call is as distorted as before, not louder.
            *sample = sample.clamp(-1., 1.) * self.volume;
        }
    }
}

/// A volume from the UI as a gain: 0 to 1, 1 for anything not a number.
pub fn clamp_volume(volume: f32) -> f32 {
    if volume.is_nan() {
        1.
    } else {
        volume.clamp(0., 1.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rnnoise_samples_keep_the_i16_range_and_are_clamped_on_the_way_back() {
        let mut floats = [0.0; 4];
        i16_to_pcm_f32(&[i16::MIN, -1, 0, i16::MAX], &mut floats);
        assert_eq!(floats, [-32768.0, -1.0, 0.0, 32767.0]);
        let mut back = [0i16; 5];
        pcm_f32_to_i16(&[-40000.0, -0.4, 0.6, 32766.6, 1e9], &mut back);
        assert_eq!(back, [i16::MIN, 0, 1, i16::MAX, i16::MAX]);
        let mut round = [0i16; 4];
        pcm_f32_to_i16(&floats, &mut round);
        assert_eq!(round, [i16::MIN, -1, 0, i16::MAX]);
    }

    #[test]
    fn a_shared_sound_has_its_own_volume_beside_the_voice() {
        let mut mixer = Mixer::default();
        mixer.set_gain(&screen_share_queue("@a"), 0.5);
        mixer.push("@a", &[0.2]);
        mixer.push(&screen_share_queue("@a"), &[0.4]);
        let mut out = [0.; 1];
        mixer.mix(&mut out);
        assert!((out[0] - 0.4).abs() < 1e-6, "0.2 voice plus half of 0.4");
    }

    #[test]
    fn a_members_volume_scales_only_their_voice() {
        let mut mixer = Mixer::default();
        mixer.set_gain("@a", 0.5);
        mixer.set_gain("@muted", 0.);
        mixer.push("@a", &[0.4, 0.4]);
        mixer.push("@b", &[0.2, 0.2]);
        mixer.push("@muted", &[0.9, 0.9]);
        let mut out = [0.; 2];
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| (s - 0.4).abs() < 1e-6), "{out:?}");

        // The volume outlives the stream, and full volume clears it.
        mixer.remove("@a");
        mixer.push("@a", &[0.4]);
        let mut out = [0.; 1];
        mixer.mix(&mut out);
        assert!((out[0] - 0.2).abs() < 1e-6);
        mixer.set_gain("@a", 1.);
        assert!(!mixer.gains.contains_key("@a"));
    }

    #[test]
    fn the_calls_volume_scales_everybody_on_top_of_their_own() {
        let mut mixer = Mixer::default();
        mixer.set_gain("b", 0.5);
        mixer.set_volume(0.5);
        mixer.push("a", &[0.4]);
        mixer.push("b", &[0.4]);
        let mut out = [0.];
        mixer.mix(&mut out);
        assert!((out[0] - 0.3).abs() < 1e-6, "{out:?}");

        // Too loud together: cut where the speakers would, then turned down.
        for member in ["a", "c"] {
            mixer.push(member, &[0.9]);
        }
        mixer.mix(&mut out);
        assert_eq!(out, [0.5]);
        mixer.set_volume(1.);
        mixer.push("a", &[0.4]);
        mixer.mix(&mut out);
        assert_eq!(out, [0.4]);
    }

    #[test]
    fn volumes_are_clamped() {
        assert_eq!(clamp_volume(2.), 1.);
        assert_eq!(clamp_volume(-1.), 0.);
        assert_eq!(clamp_volume(f32::NAN), 1.);
        assert_eq!(clamp_volume(0.3), 0.3);
    }

    #[test]
    fn sample_conversion_clamps_and_round_trips() {
        assert_eq!(f32_to_i16(2.), i16::MAX);
        assert_eq!(f32_to_i16(-2.), -i16::MAX);
        assert_eq!(f32_to_i16(0.), 0);
        assert!((i16_to_f32(f32_to_i16(0.5)) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn downmix_averages_channels() {
        let mut mono = Vec::new();
        downmix(&[1., 0., 0.5, 0.5], 2, &mut mono);
        assert_eq!(mono, [0.5, 0.5]);
        let mut same = Vec::new();
        downmix(&[0.1, 0.2], 1, &mut same);
        assert_eq!(same, [0.1, 0.2]);
    }

    #[test]
    fn same_rate_is_passed_through() {
        let mut resampler = Resampler::new(48_000, 48_000);
        let mut out = Vec::new();
        resampler.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, [0.1, 0.2, 0.3]);
    }

    #[test]
    fn resampling_scales_the_length_and_keeps_dc_steady() {
        for from in [16_000, 44_100, 96_000] {
            let mut resampler = Resampler::new(from, SAMPLE_RATE);
            let mut out = Vec::new();
            // One second of constant signal in 10 ms buffers, as devices
            // deliver it.
            let buffer = vec![0.25_f32; from as usize / 100];
            for _ in 0..100 {
                resampler.process(&buffer, &mut out);
            }
            let target = SAMPLE_RATE as isize;
            assert!(
                (out.len() as isize - target).abs() <= 2,
                "{from} Hz gave {} samples",
                out.len()
            );
            assert!(out.iter().all(|s| (s - 0.25).abs() < 1e-4));
        }
    }

    #[test]
    fn resampling_is_gapless_across_buffer_boundaries() {
        // A ramp split at arbitrary points must come out the same as in one go.
        let ramp: Vec<f32> = (0..480).map(|i| i as f32 / 480.).collect();
        let mut whole = Vec::new();
        Resampler::new(16_000, SAMPLE_RATE).process(&ramp, &mut whole);
        let mut parts = Vec::new();
        let mut resampler = Resampler::new(16_000, SAMPLE_RATE);
        for piece in ramp.chunks(37) {
            resampler.process(piece, &mut parts);
        }
        assert_eq!(whole.len(), parts.len());
        for (a, b) in whole.iter().zip(&parts) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn chunker_emits_whole_frames_only() {
        let mut chunker = Chunker::default();
        chunker.push(&vec![0.5; FRAME_SAMPLES - 1]);
        assert!(chunker.next_frame().is_none());
        chunker.push(&vec![0.5; FRAME_SAMPLES]);
        let frame = chunker.next_frame().expect("a frame");
        assert_eq!(frame.len(), FRAME_SAMPLES);
        assert!(chunker.next_frame().is_none(), "479 samples are left over");
    }

    #[test]
    fn mixer_sums_participants_and_clamps() {
        let mut mixer = Mixer::default();
        mixer.push("a", &[0.25, 0.25]);
        mixer.push("b", &[0.5, 0.9]);
        let mut out = [0.; 3];
        mixer.mix(&mut out);
        assert_eq!(out, [0.75, 1., 0.]);
    }

    #[test]
    fn mixer_bounds_latency_by_dropping_the_oldest_audio() {
        let mut mixer = Mixer::default();
        mixer.push("a", &vec![0.1; MAX_BUFFERED_SAMPLES]);
        mixer.push("a", &[0.9]);
        let mut out = vec![0.; MAX_BUFFERED_SAMPLES];
        mixer.mix(&mut out);
        assert_eq!(out.last().copied(), Some(0.9), "the newest audio survives");
    }

    #[test]
    fn deafened_mixer_is_silent_until_undeafened() {
        let mut mixer = Mixer::default();
        mixer.push("a", &[0.5; 4]);
        mixer.set_deafened(true);
        mixer.push("a", &[0.5; 4]);
        let mut out = [1.; 4];
        mixer.mix(&mut out);
        assert_eq!(out, [0.; 4]);
        mixer.set_deafened(false);
        mixer.push("a", &[0.5; 4]);
        mixer.mix(&mut out);
        assert_eq!(out, [0.5; 4]);
    }

    #[test]
    fn removed_participants_stop_contributing() {
        let mut mixer = Mixer::default();
        mixer.push("a", &[0.5; 4]);
        mixer.remove("a");
        let mut out = [1.; 4];
        mixer.mix(&mut out);
        assert_eq!(out, [0.; 4]);
    }
}
