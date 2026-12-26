use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::pcm::{Resampler, SAMPLE_RATE, downmix, f32_to_i16, i16_to_f32};

const COOLDOWN: Duration = Duration::from_secs(1);
/// What the pinned MatrixRTC LiveKit transport accepts ahead of sending it.
const QUEUE_LIMIT: Duration = Duration::from_secs(1);
/// Allows for scheduling jitter and the encoder's own frame.
const DRAIN_MARGIN: Duration = Duration::from_millis(50);

/// The published track's send queue. The transport sends in real time and does
/// not say how much is still waiting, so this keeps count of what it was given.
#[derive(Default)]
pub(crate) struct TrackQueue {
    /// When everything handed over so far has been sent.
    empty_at: Option<Instant>,
    /// The same for the last frame that carried microphone audio.
    mic_sent_at: Option<Instant>,
}

impl TrackQueue {
    /// Records a frame the transport has just accepted.
    pub(crate) fn push(&mut self, length: Duration, has_mic: bool, now: Instant) {
        let start = self.empty_at.map_or(now, |at| at.max(now));
        let end = (start + length).min(now + QUEUE_LIMIT);
        self.empty_at = Some(end);
        if has_mic {
            self.mic_sent_at = Some(end);
        }
    }

    /// Microphone audio may still be waiting, so unmuting would send it.
    pub(crate) fn holds_mic_audio(&self, now: Instant) -> bool {
        self.mic_sent_at.is_some_and(|at| now < at + DRAIN_MARGIN)
    }

    /// When muting can no longer cut anything off.
    pub(crate) fn drained_at(&self, now: Instant) -> Instant {
        self.empty_at.map_or(now, |at| at + DRAIN_MARGIN)
    }
}

/// One clip at a time, with a pause after it finishes or is cancelled.
#[derive(Default)]
pub(crate) struct SoundboardMix {
    clip: Option<Clip>,
    last_end: Option<Instant>,
}

struct Clip {
    samples: Vec<f32>,
    position: usize,
    local_gain: f32,
    /// Dropped with the clip, which tells [`ClipPlaying`].
    _end: oneshot::Sender<()>,
}

/// A clip that has started.
#[derive(Debug)]
pub struct ClipPlaying(oneshot::Receiver<()>);

impl ClipPlaying {
    /// Waits until nothing of the clip is left: it is over, was stopped or the
    /// call has ended.
    pub async fn ended(self) {
        // Nothing is ever sent.
        let _ = self.0.await;
    }
}

pub(crate) enum PlayError {
    Empty,
    Playing,
    Cooldown,
}

impl SoundboardMix {
    pub(crate) fn start(
        &mut self,
        samples: Vec<f32>,
        local_gain: f32,
        now: Instant,
    ) -> Result<ClipPlaying, PlayError> {
        if self.is_playing() {
            return Err(PlayError::Playing);
        }
        if self.last_end.is_some_and(|end| now - end < COOLDOWN) {
            return Err(PlayError::Cooldown);
        }
        if samples.is_empty() {
            return Err(PlayError::Empty);
        }
        let (end, playing) = oneshot::channel();
        self.clip = Some(Clip {
            samples,
            position: 0,
            local_gain,
            _end: end,
        });
        Ok(ClipPlaying(playing))
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.clip.is_some()
    }

    pub(crate) fn cancel(&mut self, now: Instant) {
        if self.clip.take().is_some() {
            self.last_end = Some(now);
        }
    }

    /// Mixes the next slice into the mic frame and returns the clip-only signal
    /// for the local playback device and its echo canceller reference.
    pub(crate) fn mix(&mut self, mic: &mut [i16], local: &mut [f32], now: Instant) {
        let Some(clip) = &mut self.clip else {
            return;
        };
        let len = mic.len().min(clip.samples.len() - clip.position);
        let samples = &clip.samples[clip.position..clip.position + len];
        sum_without_clipping(mic, samples);
        for (out, sample) in local.iter_mut().zip(samples) {
            *out = sample * clip.local_gain;
        }
        clip.position += len;
        if clip.position == clip.samples.len() {
            self.cancel(now);
        }
    }
}

/// A clip as the call sends it: mono at the call's rate, at its own volume.
pub(crate) fn prepare_clip(samples: &[f32], channels: u16, rate: u32, volume: u8) -> Vec<f32> {
    if channels == 0 || rate == 0 {
        return Vec::new();
    }
    let mut mono = Vec::new();
    downmix(samples, usize::from(channels), &mut mono);
    let mut output = Vec::new();
    Resampler::new(rate, SAMPLE_RATE).process(&mono, &mut output);
    let gain = f32::from(volume.min(100)) / 100.0;
    for sample in &mut output {
        *sample *= gain;
    }
    output
}

fn sum_without_clipping(mic: &mut [i16], clip: &[f32]) {
    let sums = |sample, index| i16_to_f32(sample) + clip.get(index).copied().unwrap_or(0.0);
    let peak = mic
        .iter()
        .enumerate()
        .fold(1.0_f32, |peak, (index, &sample)| {
            peak.max(sums(sample, index).abs())
        });
    for (index, sample) in mic.iter_mut().enumerate() {
        *sample = f32_to_i16(sums(*sample, index) / peak);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmixes_and_resamples_stereo_to_the_call_rate() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let stereo: Vec<_> = (0..rate).flat_map(|_| [0.25, 0.75]).collect();
            let samples = prepare_clip(&stereo, 2, rate, 50);
            assert!(samples.len().abs_diff(SAMPLE_RATE as usize) <= 1);
            assert!(samples.iter().all(|sample| *sample == 0.25));
        }
    }

    #[test]
    fn normalizes_the_sum_without_flattening_peaks() {
        let mut mic = [f32_to_i16(0.75), f32_to_i16(0.5), 0];
        sum_without_clipping(&mut mic, &[0.75, 0.75, -0.75]);
        assert_eq!(mic[0], i16::MAX);
        assert!((i16_to_f32(mic[1]) - 1.25 / 1.5).abs() < 1e-4);
        assert!((i16_to_f32(mic[2]) + 0.5).abs() < 1e-4);
    }

    #[test]
    fn a_live_microphone_leaves_almost_nothing_to_drain() {
        let start = Instant::now();
        let frame = Duration::from_millis(10);
        let mut queue = TrackQueue::default();
        assert!(!queue.holds_mic_audio(start));
        assert_eq!(queue.drained_at(start), start);
        for n in 0..500 {
            queue.push(frame, true, start + frame * n);
        }
        let last = start + frame * 499;
        assert!(queue.holds_mic_audio(last));
        assert!(!queue.holds_mic_audio(last + frame + DRAIN_MARGIN));
    }

    #[test]
    fn a_backlog_is_waited_for_up_to_the_transport_limit() {
        let start = Instant::now();
        let frame = Duration::from_millis(10);
        let mut queue = TrackQueue::default();
        for _ in 0..30 {
            queue.push(frame, true, start);
        }
        assert_eq!(queue.drained_at(start), start + frame * 30 + DRAIN_MARGIN);
        for _ in 0..200 {
            queue.push(frame, true, start);
        }
        assert_eq!(queue.drained_at(start), start + QUEUE_LIMIT + DRAIN_MARGIN);
    }

    #[test]
    fn clip_audio_does_not_extend_the_wait_for_the_microphone() {
        let start = Instant::now();
        let frame = Duration::from_millis(10);
        let mut queue = TrackQueue::default();
        queue.push(frame, true, start);
        queue.push(frame, false, start);
        assert!(!queue.holds_mic_audio(start + frame + DRAIN_MARGIN));
        assert_eq!(queue.drained_at(start), start + frame * 2 + DRAIN_MARGIN);
    }

    #[test]
    fn a_clip_tells_when_it_is_over() {
        let over = |playing: &mut ClipPlaying| {
            playing.0.try_recv() == Err(oneshot::error::TryRecvError::Closed)
        };
        let start = Instant::now();
        let mut mixer = SoundboardMix::default();
        let Ok(mut playing) = mixer.start(vec![0.5; 4], 1.0, start) else {
            panic!("the clip did not start");
        };
        mixer.mix(&mut [0; 3], &mut [0.0; 3], start);
        assert!(!over(&mut playing));
        mixer.mix(&mut [0; 3], &mut [0.0; 3], start);
        assert!(over(&mut playing));

        let Ok(mut playing) = mixer.start(vec![0.5; 4], 1.0, start + COOLDOWN) else {
            panic!("the clip did not start");
        };
        assert!(!over(&mut playing));
        mixer.cancel(start + COOLDOWN);
        assert!(over(&mut playing));
    }

    #[test]
    fn cooldown_starts_when_the_clip_ends() {
        let start = Instant::now();
        let mut mixer = SoundboardMix::default();
        assert!(mixer.start(vec![0.5; 2], 0.5, start).is_ok());
        let finish = start + Duration::from_secs(2);
        assert!(matches!(
            mixer.start(vec![0.5], 1.0, finish),
            Err(PlayError::Playing)
        ));
        let (mut mic, mut local) = ([0; 3], [0.0; 3]);
        mixer.mix(&mut mic, &mut local, finish);
        assert_eq!(mic, [f32_to_i16(0.5), f32_to_i16(0.5), 0]);
        assert_eq!(local, [0.25, 0.25, 0.0]);
        assert!(matches!(
            mixer.start(vec![0.5], 1.0, finish + Duration::from_millis(999)),
            Err(PlayError::Cooldown)
        ));
        assert!(mixer.start(vec![0.5], 1.0, finish + COOLDOWN).is_ok());
    }
}
