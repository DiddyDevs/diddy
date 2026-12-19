//! Mixing the sound of several applications: a small jitter buffer for each
//! and a clock that says when the next block is due (`system-audio-mix.h` of
//! the previous client).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::{BLOCK_FRAMES, BLOCK_SAMPLES, CHANNELS};
use crate::pcm::SAMPLE_RATE;

/// How long one block plays.
const BLOCK: Duration = Duration::from_millis(10);
/// Per application: 200 ms. More is dropped, oldest first.
const CAPACITY_SAMPLES: usize = SAMPLE_RATE as usize / 5 * CHANNELS;
/// An application joins the mix once this many blocks are buffered...
const START_BLOCKS: usize = 2;
/// ...and one more after each time it ran dry, up to this (bursty producers).
const MAX_START_BLOCKS: usize = 5;
/// More queued than this (the producer's clock runs fast): back to the start
/// level.
const HIGH_WATER_BLOCKS: usize = 12;
/// A late tick produces at most this many blocks at once, then the clock
/// starts again from now.
const MAX_CATCHUP: u32 = 5;

/// What one application played and the mix has not taken yet.
pub(super) struct Jitter {
    samples: VecDeque<f32>,
    playing: bool,
    start_blocks: usize,
}

impl Default for Jitter {
    fn default() -> Self {
        Self {
            samples: VecDeque::new(),
            playing: false,
            start_blocks: START_BLOCKS,
        }
    }
}

impl Jitter {
    /// Appends interleaved stereo samples. Samples that are not numbers
    /// become silence.
    pub(super) fn push(&mut self, samples: impl IntoIterator<Item = f32>) {
        self.samples.extend(
            samples
                .into_iter()
                .map(|sample| if sample.is_finite() { sample } else { 0.0 }),
        );
        let excess = self.samples.len().saturating_sub(CAPACITY_SAMPLES);
        // Whole frames only, or left and right would swap.
        self.samples.drain(..excess.next_multiple_of(CHANNELS));
    }

    /// Adds one block of this application to `block`, if it has one. An
    /// application only plays whole blocks: with less queued it pauses, keeps
    /// what it has and buffers up again, instead of playing a part of a block
    /// followed by silence (a crackle).
    pub(super) fn mix_into(&mut self, block: &mut [f32; BLOCK_SAMPLES]) {
        if !self.playing {
            if self.samples.len() < self.start_blocks * BLOCK_SAMPLES {
                return;
            }
            self.playing = true;
        }
        if self.samples.len() < BLOCK_SAMPLES {
            self.playing = false;
            self.start_blocks = (self.start_blocks + 1).min(MAX_START_BLOCKS);
            return;
        }
        if self.samples.len() > HIGH_WATER_BLOCKS * BLOCK_FRAMES * CHANNELS {
            let excess = self.samples.len() - self.start_blocks * BLOCK_SAMPLES;
            self.samples.drain(..excess.next_multiple_of(CHANNELS));
        }
        for (out, sample) in block.iter_mut().zip(self.samples.drain(..BLOCK_SAMPLES)) {
            *out += sample;
        }
    }
}

/// When the next mixed block is due.
pub(super) struct Clock {
    next: Instant,
}

impl Clock {
    pub(super) fn starting(now: Instant) -> Self {
        Self { next: now + BLOCK }
    }

    /// How many blocks are due at `now`. Missed ticks are caught up, but only
    /// a few at once; after a longer stall the clock starts again from `now`
    /// instead of bursting.
    pub(super) fn blocks_due(&mut self, now: Instant) -> u32 {
        let Some(late) = now.checked_duration_since(self.next) else {
            return 0;
        };
        let due = 1 + (late.as_micros() / BLOCK.as_micros()) as u32;
        if due > MAX_CATCHUP {
            self.next = now + BLOCK;
            return MAX_CATCHUP;
        }
        self.next += BLOCK * due;
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(jitter: &mut Jitter, samples: usize, value: f32) {
        jitter.push(std::iter::repeat_n(value, samples));
    }

    fn mix(jitter: &mut Jitter) -> [f32; BLOCK_SAMPLES] {
        let mut block = [0.0; BLOCK_SAMPLES];
        jitter.mix_into(&mut block);
        block
    }

    #[test]
    fn an_application_starts_with_two_blocks_and_only_plays_whole_ones() {
        let mut jitter = Jitter::default();
        fill(&mut jitter, BLOCK_SAMPLES + 100, 0.5);
        assert_eq!(mix(&mut jitter)[0], 0.0, "one block is not enough yet");
        fill(&mut jitter, BLOCK_SAMPLES - 100, 0.5);
        assert!(mix(&mut jitter).iter().all(|&s| s == 0.5));
        assert!(mix(&mut jitter).iter().all(|&s| s == 0.5));
        // Ran dry: the part of a block is kept, not played.
        fill(&mut jitter, 100, 0.25);
        assert_eq!(mix(&mut jitter)[0], 0.0);
        assert_eq!(jitter.samples.len(), 100);
        // Now it buffers one block more before playing again.
        fill(&mut jitter, 2 * BLOCK_SAMPLES - 100, 0.25);
        assert_eq!(mix(&mut jitter)[0], 0.0);
        fill(&mut jitter, BLOCK_SAMPLES, 0.25);
        assert_eq!(mix(&mut jitter)[0], 0.25);
    }

    #[test]
    fn the_start_level_is_bounded() {
        let mut jitter = Jitter::default();
        for _ in 0..20 {
            jitter.playing = true;
            jitter.samples.clear();
            mix(&mut jitter);
        }
        assert_eq!(jitter.start_blocks, MAX_START_BLOCKS);
    }

    #[test]
    fn applications_add_up_and_broken_samples_are_silence() {
        let (mut a, mut b) = (Jitter::default(), Jitter::default());
        fill(&mut a, 2 * BLOCK_SAMPLES, 0.25);
        fill(&mut b, 2 * BLOCK_SAMPLES, 0.25);
        let mut block = [0.0; BLOCK_SAMPLES];
        a.mix_into(&mut block);
        b.mix_into(&mut block);
        assert!(block.iter().all(|&s| s == 0.5));

        let mut broken = Jitter::default();
        broken.push([f32::NAN, f32::INFINITY]);
        assert_eq!(broken.samples, [0.0, 0.0]);
    }

    #[test]
    fn a_producer_running_ahead_is_cut_back_to_the_newest_audio() {
        let mut jitter = Jitter::default();
        fill(&mut jitter, HIGH_WATER_BLOCKS * BLOCK_SAMPLES, 0.1);
        fill(&mut jitter, BLOCK_SAMPLES, 0.9);
        assert_eq!(mix(&mut jitter)[0], 0.1);
        assert_eq!(jitter.samples.len(), (START_BLOCKS - 1) * BLOCK_SAMPLES);
        assert_eq!(mix(&mut jitter)[0], 0.9);
    }

    #[test]
    fn a_full_buffer_drops_the_oldest_frames() {
        let mut jitter = Jitter::default();
        fill(&mut jitter, CAPACITY_SAMPLES, 0.1);
        fill(&mut jitter, 20, 0.9);
        assert_eq!(jitter.samples.len(), CAPACITY_SAMPLES);
        assert_eq!(jitter.samples.back(), Some(&0.9));
    }

    #[test]
    fn the_clock_catches_up_but_does_not_burst_after_a_stall() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = Clock::starting(start);
        assert_eq!(clock.blocks_due(at(9)), 0);
        assert_eq!(clock.blocks_due(at(10)), 1);
        // 25 ms late: this tick and two missed ones, and the grid stays.
        assert_eq!(clock.blocks_due(at(45)), 3);
        assert_eq!(clock.blocks_due(at(49)), 0);
        assert_eq!(clock.blocks_due(at(50)), 1);
        assert_eq!(clock.blocks_due(at(2000)), MAX_CATCHUP);
        assert_eq!(clock.blocks_due(at(2009)), 0);
        assert_eq!(clock.blocks_due(at(2010)), 1);
    }
}
