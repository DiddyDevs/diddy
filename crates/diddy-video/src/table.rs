#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
//! When each sample of a track is shown, from the MP4 sample tables, and
//! where decoding has to start to show a given moment.

use std::time::Duration;

/// The timing of a video track's samples, in decode order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SampleTable {
    /// Units per second of the times below.
    pub timescale: u32,
    /// When each sample is shown, shifted so the first shown sample is at 0
    /// (what an edit list usually does for B-frame streams).
    pub pts: Vec<i64>,
    /// Whether decoding can start at the sample (a key frame).
    pub sync: Vec<bool>,
}

/// One `stts` entry: `count` samples that each last `delta`.
pub(crate) type TimeToSample = (u32, u32);
/// One `ctts` entry: `count` samples shown `offset` after they are decoded.
pub(crate) type CompositionOffset = (u32, i32);

/// Longest table that is built: at 60 frames a second, more than 13 hours.
pub(crate) const MAX_SAMPLES: usize = 3_000_000;

impl SampleTable {
    /// Builds the table from the `stts` and `ctts` entries and the 1-based
    /// numbers of the key frames (`stss`; `None` when every sample is one).
    /// `count` is the number of samples the track declares; entries beyond it
    /// are ignored and missing ones end the table early.
    pub(crate) fn new(
        timescale: u32,
        count: u32,
        stts: &[TimeToSample],
        ctts: &[CompositionOffset],
        stss: Option<&[u32]>,
    ) -> Self {
        let count = (count as usize).min(MAX_SAMPLES);
        let mut dts = Vec::with_capacity(count);
        let mut time = 0i64;
        'outer: for (samples, delta) in stts {
            for _ in 0..*samples {
                if dts.len() == count {
                    break 'outer;
                }
                dts.push(time);
                time = time.saturating_add(i64::from(*delta));
            }
        }
        let mut offsets = ctts.iter().flat_map(|(samples, offset)| {
            std::iter::repeat_n(i64::from(*offset), *samples as usize)
        });
        let mut pts: Vec<i64> = dts
            .iter()
            .map(|dts| dts.saturating_add(offsets.next().unwrap_or(0)))
            .collect();
        if let Some(first) = pts.iter().copied().min() {
            for time in &mut pts {
                *time -= first;
            }
        }
        let sync = match stss {
            None => vec![true; pts.len()],
            Some(numbers) => {
                let mut sync = vec![false; pts.len()];
                for number in numbers {
                    if let Some(slot) = (*number as usize)
                        .checked_sub(1)
                        .and_then(|index| sync.get_mut(index))
                    {
                        *slot = true;
                    }
                }
                // A stream must start somewhere; a table without its first
                // key frame is decoded from the start anyway.
                if let Some(first) = sync.first_mut() {
                    *first = true;
                }
                sync
            }
        };
        Self {
            timescale: timescale.max(1),
            pts,
            sync,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.pts.len()
    }

    /// Whether pictures are shown in another order than they are decoded in: the video has
    /// B-frames.
    pub(crate) fn reorders(&self) -> bool {
        !self.pts.is_sorted()
    }

    pub(crate) fn ticks(&self, time: Duration) -> i64 {
        let ticks = time.as_nanos() * u128::from(self.timescale) / 1_000_000_000;
        i64::try_from(ticks).unwrap_or(i64::MAX)
    }

    pub(crate) fn time(&self, ticks: i64) -> Duration {
        let ticks = u64::try_from(ticks.max(0)).unwrap_or(0);
        Duration::from_nanos(
            u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(self.timescale))
                .unwrap_or(u64::MAX),
        )
    }

    /// The index (decode order) of the key frame to start decoding at so
    /// that the frame shown at `time` comes out: the last key frame shown
    /// at or before `time`.
    pub(crate) fn start_for(&self, time: Duration) -> usize {
        let target = self.ticks(time);
        let mut start = 0;
        for (index, (pts, sync)) in self.pts.iter().zip(&self.sync).enumerate() {
            if *sync && *pts <= target {
                start = index;
            }
        }
        start
    }

    /// The key frame index from [`Self::start_for`] if it is ahead of `next`.
    pub(crate) fn catch_up(&self, next: usize, time: Duration) -> Option<usize> {
        let key = self.start_for(time);
        (key > next).then_some(key)
    }

    /// When the frame that is on screen at `time` was shown: the latest
    /// presentation time at or before it (0 before the first frame).
    pub(crate) fn shown_at(&self, time: Duration) -> i64 {
        let target = self.ticks(time);
        self.pts
            .iter()
            .copied()
            .filter(|pts| *pts <= target)
            .max()
            .unwrap_or(0)
    }

    /// How long the track runs: until the last shown frame ends.
    pub(crate) fn duration(&self, track_duration: Duration) -> Duration {
        let last = self.pts.iter().copied().max().unwrap_or(0);
        track_duration.max(self.time(last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_times_add_up_and_offsets_shift_to_zero() {
        // I P B B as a muxer writes it: decoded I P B B, shown I B B P.
        let table = SampleTable::new(
            90_000,
            4,
            &[(4, 3000)],
            &[(1, 6000), (1, 15_000), (2, 3000)],
            Some(&[1]),
        );
        assert_eq!(table.pts, vec![0, 12_000, 3000, 6000]);
        assert_eq!(table.sync, vec![true, false, false, false]);
        assert_eq!(table.len(), 4);
    }

    #[test]
    fn without_stss_every_sample_is_a_key_frame() {
        let table = SampleTable::new(25, 3, &[(3, 1)], &[], None);
        assert_eq!(table.pts, vec![0, 1, 2]);
        assert_eq!(table.sync, vec![true; 3]);
    }

    #[test]
    fn the_declared_count_limits_the_table() {
        let table = SampleTable::new(25, 2, &[(5, 1)], &[], None);
        assert_eq!(table.len(), 2);
        let short = SampleTable::new(25, 9, &[(3, 1)], &[], Some(&[1, 99, 0]));
        assert_eq!(short.len(), 3);
        assert_eq!(short.sync, vec![true, false, false]);
    }

    #[test]
    fn seeking_starts_at_the_last_key_frame_before_the_target() {
        // Key frames every 30 samples at 30 fps.
        let keys: Vec<u32> = (0..4).map(|i| i * 30 + 1).collect();
        let table = SampleTable::new(30, 120, &[(120, 1)], &[], Some(&keys));
        assert_eq!(table.start_for(Duration::ZERO), 0);
        assert_eq!(table.start_for(Duration::from_millis(999)), 0);
        assert_eq!(table.start_for(Duration::from_secs(1)), 30);
        assert_eq!(table.start_for(Duration::from_millis(2500)), 60);
        assert_eq!(table.start_for(Duration::from_secs(60)), 90);
    }

    #[test]
    fn catching_up_goes_to_the_last_key_frame_that_is_still_ahead() {
        // Key frames at 0, 1, 2 and 3 seconds.
        let keys: Vec<u32> = (0..4).map(|i| i * 30 + 1).collect();
        let table = SampleTable::new(30, 120, &[(120, 1)], &[], Some(&keys));
        let ms = Duration::from_millis;
        assert_eq!(table.catch_up(10, ms(2500)), Some(60));
        // None between the next sample and the moment that plays.
        assert_eq!(table.catch_up(10, ms(900)), None);
        assert_eq!(table.catch_up(60, ms(2500)), None);
        assert_eq!(table.catch_up(95, ms(9000)), None);
    }

    #[test]
    fn catch_up_selects_the_key_frame_at_the_first_nanosecond_after_tick_3003() {
        let table = SampleTable::new(90_000, 3, &[(3, 3003)], &[], None);
        let ns = Duration::from_nanos;
        assert_eq!(table.catch_up(0, ns(33_366_666)), None);
        assert_eq!(table.catch_up(0, ns(33_366_667)), Some(1));
        assert_eq!(table.catch_up(1, ns(66_733_334)), Some(2));
    }

    #[test]
    fn the_frame_on_screen_is_the_last_one_shown() {
        let table = SampleTable::new(
            90_000,
            4,
            &[(4, 3000)],
            &[(1, 6000), (1, 15_000), (2, 3000)],
            None,
        );
        // Shown at 0, 3000, 6000, 12000 ticks.
        assert_eq!(table.shown_at(Duration::ZERO), 0);
        assert_eq!(table.shown_at(Duration::from_millis(50)), 3000);
        assert_eq!(table.shown_at(Duration::from_millis(100)), 6000);
        assert_eq!(table.shown_at(Duration::from_secs(9)), 12_000);
    }

    #[test]
    fn ticks_and_times_convert_both_ways() {
        let table = SampleTable::new(600, 0, &[], &[], None);
        assert_eq!(table.ticks(Duration::from_millis(1500)), 900);
        assert_eq!(table.time(900), Duration::from_millis(1500));
        assert_eq!(table.time(-5), Duration::ZERO);
        let zero = SampleTable::new(0, 0, &[], &[], None);
        assert_eq!(zero.timescale, 1);
    }

    #[test]
    fn the_duration_covers_the_last_frame() {
        let table = SampleTable::new(10, 3, &[(3, 10)], &[], None);
        assert_eq!(
            table.duration(Duration::from_secs(3)),
            Duration::from_secs(3)
        );
        assert_eq!(table.duration(Duration::ZERO), Duration::from_secs(2));
    }
}
