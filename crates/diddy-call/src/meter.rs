//! Audio meters for automated call tests (feature `test-control`).
//!
//! Three points of the real pipeline are metered, each with a rolling window of
//! about one second (RMS and peak in dBFS) and the number of frames and samples
//! seen since the call started:
//!
//! * [`capture`]: what is handed to LiveKit for publishing (after the audio
//!   processing module and the soundboard mix);
//! * [`remote`]: the decoded PCM of one remote participant's audio track (after
//!   E2EE decryption: a track that cannot be decrypted delivers nothing or
//!   silence);
//! * [`output`]: the final mix the playback callback hands to the output device.
//!
//! Recording is a handful of relaxed atomic operations per 10 ms frame. The
//! window is ten buckets of 100 ms; the maths takes the time as an argument so
//! it is testable without a clock.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Length of one bucket of the rolling window.
const BUCKET_MS: u64 = 100;
/// Buckets in the window: one second.
const BUCKETS: usize = 10;
/// What silence reads as; JSON has no minus infinity.
pub const FLOOR_DBFS: f64 = -120.0;
/// Full scale of 16-bit samples.
const FULL_SCALE: f64 = 32768.0;

#[derive(Default)]
struct Bucket {
    /// `ms / BUCKET_MS` plus one of the interval this bucket holds; 0 is empty.
    tag: AtomicU64,
    sum_sq: AtomicU64,
    count: AtomicU64,
    peak: AtomicU32,
}

/// One metered point of the pipeline. Has one writer thread; any thread reads.
#[derive(Default)]
pub struct Meter {
    buckets: [Bucket; BUCKETS],
    frames: AtomicU64,
    samples: AtomicU64,
}

/// What a [`Meter`] read over its window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub rms_dbfs: f64,
    pub peak_dbfs: f64,
    /// Samples inside the window (48 000 for a second of mono audio).
    pub window_samples: u64,
    /// Frames recorded since the meter was created.
    pub frames: u64,
    pub samples: u64,
}

/// dBFS of an amplitude in 0.0..=1.0 of full scale, floored at [`FLOOR_DBFS`].
pub fn dbfs(amplitude: f64) -> f64 {
    if amplitude <= 0.0 {
        return FLOOR_DBFS;
    }
    (20.0 * amplitude.log10()).max(FLOOR_DBFS)
}

impl Meter {
    /// Records a frame of 16-bit samples at `now_ms` (milliseconds on any
    /// monotonic clock).
    pub fn record_i16_at(&self, now_ms: u64, samples: &[i16]) {
        self.record_at(now_ms, samples.iter().map(|&s| u32::from(s.unsigned_abs())));
    }

    /// Records a frame of samples in -1.0..=1.0.
    pub fn record_f32_at(&self, now_ms: u64, samples: &[f32]) {
        self.record_at(
            now_ms,
            samples
                .iter()
                .map(|&s| (f64::from(s.abs().min(1.0)) * FULL_SCALE) as u32),
        );
    }

    pub fn record_i16(&self, samples: &[i16]) {
        self.record_i16_at(now_ms(), samples);
    }

    pub fn record_f32(&self, samples: &[f32]) {
        self.record_f32_at(now_ms(), samples);
    }

    /// `magnitudes` are absolute sample values on the 16-bit scale.
    fn record_at(&self, now_ms: u64, magnitudes: impl Iterator<Item = u32>) {
        let tag = now_ms / BUCKET_MS + 1;
        let bucket = &self.buckets[(tag as usize) % BUCKETS];
        if bucket.tag.load(Ordering::Relaxed) != tag {
            bucket.sum_sq.store(0, Ordering::Relaxed);
            bucket.count.store(0, Ordering::Relaxed);
            bucket.peak.store(0, Ordering::Relaxed);
            bucket.tag.store(tag, Ordering::Relaxed);
        }
        let (mut sum_sq, mut count, mut peak) = (0_u64, 0_u64, 0_u32);
        for magnitude in magnitudes {
            sum_sq += u64::from(magnitude) * u64::from(magnitude);
            count += 1;
            peak = peak.max(magnitude);
        }
        bucket.sum_sq.fetch_add(sum_sq, Ordering::Relaxed);
        bucket.count.fetch_add(count, Ordering::Relaxed);
        bucket.peak.fetch_max(peak, Ordering::Relaxed);
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.samples.fetch_add(count, Ordering::Relaxed);
    }

    /// The window ending at `now_ms`.
    pub fn read_at(&self, now_ms: u64) -> Reading {
        let current = now_ms / BUCKET_MS + 1;
        let (mut sum_sq, mut count, mut peak) = (0_u128, 0_u64, 0_u32);
        for bucket in &self.buckets {
            let tag = bucket.tag.load(Ordering::Relaxed);
            if tag == 0 || tag > current || current - tag >= BUCKETS as u64 {
                continue;
            }
            sum_sq += u128::from(bucket.sum_sq.load(Ordering::Relaxed));
            count += bucket.count.load(Ordering::Relaxed);
            peak = peak.max(bucket.peak.load(Ordering::Relaxed));
        }
        let rms = if count == 0 {
            0.0
        } else {
            (sum_sq as f64 / count as f64).sqrt() / FULL_SCALE
        };
        Reading {
            rms_dbfs: dbfs(rms),
            peak_dbfs: dbfs(f64::from(peak) / FULL_SCALE),
            window_samples: count,
            frames: self.frames.load(Ordering::Relaxed),
            samples: self.samples.load(Ordering::Relaxed),
        }
    }

    pub fn read(&self) -> Reading {
        self.read_at(now_ms())
    }
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[derive(Default)]
struct Registry {
    capture: Arc<Meter>,
    output: Arc<Meter>,
    remote: Mutex<HashMap<String, Arc<Meter>>>,
    /// Bumped when a call starts or ends, to stop the log loop of the old one.
    generation: AtomicU64,
}

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Registry::default)
}

fn remotes() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Meter>>> {
    registry()
        .remote
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// What we hand to LiveKit for publishing.
pub fn capture() -> &'static Meter {
    &registry().capture
}

/// The mix handed to the output device.
pub fn output() -> &'static Meter {
    &registry().output
}

/// The decoded audio of a remote participant's track. Having a meter at all
/// means the track is subscribed. `queue` is the member ID, with the mixer's
/// suffix for a screen share's sound.
pub fn remote(queue: &str) -> Arc<Meter> {
    remotes().entry(queue.to_owned()).or_default().clone()
}

/// The track is gone.
pub fn remove_remote(queue: &str) {
    remotes().remove(queue);
}

/// All meters at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub capture: Reading,
    pub output: Reading,
    /// By queue name (member ID), sorted.
    pub remote: Vec<(String, Reading)>,
}

pub fn snapshot() -> Snapshot {
    let at = now_ms();
    let mut remote: Vec<_> = remotes()
        .iter()
        .map(|(name, meter)| (name.clone(), meter.read_at(at)))
        .collect();
    remote.sort_by(|a, b| a.0.cmp(&b.0));
    Snapshot {
        capture: capture().read_at(at),
        output: output().read_at(at),
        remote,
    }
}

impl Snapshot {
    /// The line the call logs every two seconds.
    pub fn summary(&self) -> String {
        let one = |r: &Reading| {
            format!(
                "rms {:.1} peak {:.1} dBFS, {} frames",
                r.rms_dbfs, r.peak_dbfs, r.frames
            )
        };
        let mut line = format!(
            "meters: published mic [{}], playback mix [{}]",
            one(&self.capture),
            one(&self.output)
        );
        if self.remote.is_empty() {
            line.push_str(", no remote audio track");
        }
        for (member, reading) in &self.remote {
            line.push_str(&format!(", remote {member} [{}]", one(reading)));
        }
        line
    }
}

/// A call starts: forgets the last call's meters and returns the generation
/// the log loop of this call belongs to.
pub fn begin_call() -> u64 {
    let registry = registry();
    remotes().clear();
    for meter in [&registry.capture, &registry.output] {
        for bucket in &meter.buckets {
            bucket.tag.store(0, Ordering::Relaxed);
        }
        meter.frames.store(0, Ordering::Relaxed);
        meter.samples.store(0, Ordering::Relaxed);
    }
    registry.generation.fetch_add(1, Ordering::SeqCst) + 1
}

/// The call is over; its log loop stops.
pub fn end_call() {
    registry().generation.fetch_add(1, Ordering::SeqCst);
}

/// Logs [`Snapshot::summary`] every two seconds until the call of `generation`
/// ends. Target `diddy::test_control`.
pub async fn log_while_in_call(generation: u64) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        if registry().generation.load(Ordering::SeqCst) != generation {
            return;
        }
        tracing::info!(target: "diddy::test_control", "{}", snapshot().summary());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbfs_of_known_amplitudes() {
        assert_eq!(dbfs(1.0), 0.0);
        assert!((dbfs(0.5) + 6.0206).abs() < 1e-3);
        assert!((dbfs(0.1) + 20.0).abs() < 1e-9);
        assert_eq!(dbfs(0.0), FLOOR_DBFS);
        assert_eq!(dbfs(1e-9), FLOOR_DBFS);
    }

    #[test]
    fn rms_and_peak_of_a_constant_and_a_square_wave() {
        let meter = Meter::default();
        meter.record_i16_at(0, &[16384; 480]);
        let read = meter.read_at(10);
        assert!((read.rms_dbfs + 6.0206).abs() < 1e-3);
        assert!((read.peak_dbfs + 6.0206).abs() < 1e-3);
        assert_eq!(
            (read.frames, read.samples, read.window_samples),
            (1, 480, 480)
        );

        let square = Meter::default();
        let wave: Vec<i16> = (0..480)
            .map(|i| if i % 2 == 0 { 8192 } else { -8192 })
            .collect();
        square.record_i16_at(0, &wave);
        assert!((square.read_at(0).rms_dbfs + 12.0412).abs() < 1e-3);
    }

    #[test]
    fn silence_reads_as_the_floor_and_no_frames_as_none_counted() {
        let meter = Meter::default();
        assert_eq!(meter.read_at(0).frames, 0);
        assert_eq!(meter.read_at(0).rms_dbfs, FLOOR_DBFS);
        meter.record_i16_at(0, &[0; 480]);
        let read = meter.read_at(0);
        assert_eq!(
            (read.frames, read.rms_dbfs, read.peak_dbfs),
            (1, FLOOR_DBFS, FLOOR_DBFS)
        );
    }

    #[test]
    fn the_window_forgets_after_a_second_but_the_totals_stay() {
        let meter = Meter::default();
        meter.record_i16_at(0, &[16384; 480]);
        meter.record_i16_at(950, &[0; 480]);
        // Both inside the window: the RMS is that of half loud, half silent.
        assert!((meter.read_at(990).rms_dbfs + 9.0309).abs() < 1e-3);
        // 1.2 s later only the silent frame is left.
        let late = meter.read_at(1200);
        assert_eq!(late.window_samples, 480);
        assert_eq!(late.rms_dbfs, FLOOR_DBFS);
        assert_eq!((late.frames, late.samples), (2, 960));
        // Much later nothing is in the window.
        assert_eq!(meter.read_at(10_000).window_samples, 0);
    }

    #[test]
    fn a_reused_bucket_starts_empty() {
        let meter = Meter::default();
        meter.record_i16_at(0, &[16384; 480]);
        meter.record_i16_at(1000, &[100; 480]);
        let read = meter.read_at(1000);
        assert_eq!(read.window_samples, 480);
        assert!(read.peak_dbfs < -49.0);
    }

    #[test]
    fn float_samples_use_the_same_scale() {
        let meter = Meter::default();
        meter.record_f32_at(0, &[0.5; 480]);
        assert!((meter.read_at(0).rms_dbfs + 6.0206).abs() < 1e-2);
        meter.record_f32_at(0, &[3.0]);
        assert_eq!(meter.read_at(0).peak_dbfs, 0.0);
    }

    #[test]
    fn the_summary_names_every_point() {
        let snapshot = Snapshot {
            capture: Reading {
                rms_dbfs: -20.0,
                peak_dbfs: -10.0,
                window_samples: 1,
                frames: 3,
                samples: 3,
            },
            output: Reading {
                rms_dbfs: FLOOR_DBFS,
                peak_dbfs: FLOOR_DBFS,
                window_samples: 0,
                frames: 0,
                samples: 0,
            },
            remote: Vec::new(),
        };
        let line = snapshot.summary();
        assert!(line.contains("published mic [rms -20.0 peak -10.0 dBFS, 3 frames]"));
        assert!(line.contains("no remote audio track"));
    }
}
