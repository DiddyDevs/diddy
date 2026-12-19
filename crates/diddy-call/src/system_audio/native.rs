//! What the macOS and Windows captures share: a thread of their own, and
//! turning what the system delivers into the call's blocks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;

use anyhow::{Context as _, Result, anyhow};
use tracing::{info, warn};

use super::{BLOCK_SAMPLES, SystemAudioCapture};
use crate::pcm::{Resampler, SAMPLE_RATE, f32_to_i16};

/// Blocks waiting to be sent: 200 ms.
const QUEUED_BLOCKS: usize = 20;

/// Turns captured sound (interleaved stereo at the device's rate) into blocks
/// of [`BLOCK_SAMPLES`] at 48 kHz.
pub(super) struct Output {
    blocks: async_channel::Sender<Vec<i16>>,
    /// The rate the resamplers are set up for.
    rate: u32,
    resamplers: [Resampler; 2],
    /// Interleaved samples that do not fill a block yet.
    pending: Vec<i16>,
}

impl Output {
    fn new(blocks: async_channel::Sender<Vec<i16>>) -> Self {
        Self {
            blocks,
            rate: SAMPLE_RATE,
            resamplers: resamplers(SAMPLE_RATE),
            pending: Vec::new(),
        }
    }

    /// Takes interleaved stereo samples at `rate`. Returns false once nobody
    /// listens any more.
    pub(super) fn push(&mut self, stereo: &[f32], rate: u32) -> bool {
        if rate != self.rate {
            self.rate = rate;
            self.resamplers = resamplers(rate);
        }
        let (frames, _) = stereo.as_chunks::<2>();
        let [left, right] = [0, 1].map(|channel| {
            let input: Vec<f32> = frames.iter().map(|frame| frame[channel]).collect();
            let mut output = Vec::new();
            self.resamplers[channel].process(&input, &mut output);
            output
        });
        self.pending.extend(
            left.into_iter()
                .zip(right)
                .flat_map(|(left, right)| [f32_to_i16(left), f32_to_i16(right)]),
        );
        while self.pending.len() >= BLOCK_SAMPLES {
            let block = self.pending.drain(..BLOCK_SAMPLES).collect();
            // A full queue drops the block: late sound is worse than lost.
            if let Err(async_channel::TrySendError::Closed(_)) = self.blocks.try_send(block) {
                return false;
            }
        }
        true
    }

    /// Forgets what has not gone out yet.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn clear(&mut self) {
        self.pending.clear();
        self.resamplers = resamplers(self.rate);
    }
}

/// A device that reports no sensible rate is taken to run at the call's.
fn resamplers(rate: u32) -> [Resampler; 2] {
    let rate = if rate < 1000 { SAMPLE_RATE } else { rate };
    [
        Resampler::new(rate, SAMPLE_RATE),
        Resampler::new(rate, SAMPLE_RATE),
    ]
}

/// A capture running on its own thread. Dropping it stops it.
pub(super) struct ThreadCapture {
    blocks: async_channel::Receiver<Vec<i16>>,
    failure: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ThreadCapture {
    /// Runs `capture` until it is told to stop. It calls its last argument
    /// once it is up; an error before that fails the start.
    pub(super) fn start(
        capture: impl FnOnce(&mut Output, &AtomicBool, &mut dyn FnMut()) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let (sender, blocks) = async_channel::bounded(QUEUED_BLOCKS);
        let failure = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_failure, thread_stop) = (failure.clone(), stop.clone());
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("diddy-system-audio".into())
            .spawn(move || {
                let mut output = Output::new(sender);
                let mut ready = Some(ready);
                let result = capture(&mut output, &thread_stop, &mut || {
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Ok(()));
                    }
                });
                if let Err(err) = result {
                    warn!("capturing the system sound failed: {err:#}");
                    match ready.take() {
                        Some(ready) => {
                            let _ = ready.send(Err(format!("{err:#}")));
                        }
                        None => {
                            *thread_failure
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner) = Some(format!("{err:#}"));
                        }
                    }
                }
                // `output`, and with it the channel, closes only now: whoever
                // sees that reads the failure.
            })
            .context("could not start the system sound thread")?;
        let capture = Self {
            blocks,
            failure,
            stop,
            thread: Some(thread),
        };
        started
            .recv()
            .context("the sound capture stopped unexpectedly")?
            .map_err(|message| anyhow!(message))?;
        info!("capturing the system sound");
        Ok(capture)
    }
}

impl SystemAudioCapture for ThreadCapture {
    fn blocks(&self) -> async_channel::Receiver<Vec<i16>> {
        self.blocks.clone()
    }

    fn failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for ThreadCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output() -> (Output, async_channel::Receiver<Vec<i16>>) {
        let (sender, blocks) = async_channel::bounded(QUEUED_BLOCKS);
        (Output::new(sender), blocks)
    }

    #[test]
    fn packets_of_any_size_become_whole_blocks_with_the_channels_kept_apart() {
        let (mut output, blocks) = output();
        let packet: Vec<f32> = [0.5, -0.5].repeat(350);
        assert!(output.push(&packet, SAMPLE_RATE));
        assert!(blocks.try_recv().is_err(), "less than 10 ms so far");
        assert!(output.push(&packet, SAMPLE_RATE));
        let block = blocks.try_recv().expect("a block");
        assert_eq!(block.len(), BLOCK_SAMPLES);
        assert_eq!(
            block[block.len() - 2..],
            [f32_to_i16(0.5), f32_to_i16(-0.5)]
        );
    }

    #[test]
    fn another_rate_is_resampled_to_the_calls() {
        let (mut output, blocks) = output();
        // 100 ms at 44.1 kHz make ten blocks of 10 ms, give or take the last.
        for _ in 0..10 {
            assert!(output.push(&vec![0.25; 441 * 2], 44_100));
        }
        let mut received = 0;
        while blocks.try_recv().is_ok() {
            received += 1;
        }
        assert!((9..=10).contains(&received), "{received} blocks");
        output.clear();
        assert!(output.pending.is_empty());
    }

    #[test]
    fn a_receiver_that_is_gone_ends_the_capture() {
        let (mut output, blocks) = output();
        drop(blocks);
        assert!(!output.push(&vec![0.; BLOCK_SAMPLES], SAMPLE_RATE));
    }

    #[test]
    fn a_capture_that_cannot_start_says_why() {
        let result = ThreadCapture::start(|_, _, _| Err(anyhow!("no permission")));
        assert_eq!(
            result.err().map(|err| err.to_string()),
            Some("no permission".to_owned())
        );
    }

    #[test]
    fn a_capture_that_ends_later_closes_the_blocks_and_says_why() {
        let capture = ThreadCapture::start(|output, _, ready| {
            ready();
            output.push(&vec![0.; BLOCK_SAMPLES], SAMPLE_RATE);
            Err(anyhow!("the device went away"))
        })
        .expect("it started");
        let blocks = capture.blocks();
        while blocks.recv_blocking().is_ok() {}
        assert_eq!(capture.failure().as_deref(), Some("the device went away"));
    }

    #[test]
    fn dropping_a_capture_stops_its_thread() {
        let capture = ThreadCapture::start(|_, stop, ready| {
            ready();
            while !stop.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
            Ok(())
        })
        .expect("it started");
        drop(capture);
    }
}
