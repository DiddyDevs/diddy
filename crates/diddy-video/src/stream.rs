//! The thread that decodes a playing video a few frames ahead of the screen.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};

use crate::decoder::{VideoDecoder, VideoFile, VideoInfo};
use crate::present::VideoFrame;

/// Frames decoded ahead: enough to ride out a slow frame, few enough that a
/// paused 1080p video does not hold much memory.
const AHEAD: usize = 2;

enum Command {
    /// Wake a decoder with a full queue only when a slot is freed. No
    /// polling while a background video is paused in an inactive window.
    Consumed,
    Recycle(Vec<u8>),
    Seek(u64, Duration),
    MaxSize((u32, u32)),
}

/// A video being decoded on its own thread. Dropping it stops the thread.
pub struct VideoStream {
    commands: Sender<Command>,
    frames: Receiver<(u64, VideoFrame)>,
    /// Bumped by every seek; frames of an older one are thrown away.
    generation: u64,
    /// One more than the generation whose frames have all been decoded.
    ended: Arc<AtomicU64>,
    /// The position that plays, in microseconds.
    playing: Arc<AtomicU64>,
    info: VideoInfo,
}

impl VideoStream {
    /// Starts decoding at the frame on screen at `start`, each frame fitting
    /// within `max_size` pixels.
    pub fn start(file: VideoFile, start: Duration, max_size: (u32, u32)) -> Result<Self> {
        Self::start_sampled(file, start, max_size, Duration::ZERO)
    }

    /// As in [`Self::start`], but skip colour conversion and output of
    /// pictures closer together than `min_interval`.
    pub fn start_sampled(
        file: VideoFile,
        start: Duration,
        max_size: (u32, u32),
        min_interval: Duration,
    ) -> Result<Self> {
        let mut decoder = VideoDecoder::new(file, start, max_size)?;
        decoder.set_min_interval(min_interval);
        let info = decoder.info();
        let (commands, command_rx) = mpsc::channel();
        let (frame_tx, frames) = mpsc::sync_channel(AHEAD);
        let ended = Arc::new(AtomicU64::new(0));
        let thread_ended = ended.clone();
        let playing = Arc::new(AtomicU64::new(0));
        let thread_playing = playing.clone();
        thread::Builder::new()
            .name("diddy-video".into())
            .spawn(move || run(decoder, command_rx, frame_tx, thread_ended, thread_playing))
            .context("could not start the video decoder")?;
        Ok(Self {
            commands,
            frames,
            generation: 0,
            ended,
            playing,
            info,
        })
    }

    pub fn info(&self) -> VideoInfo {
        self.info
    }

    /// Says which position plays now, so that a decoder that cannot keep up
    /// leaves out pictures instead of falling further and further behind.
    pub fn set_playing(&self, position: Duration) {
        let micros = u64::try_from(position.as_micros()).unwrap_or(u64::MAX);
        self.playing.store(micros, Ordering::Relaxed);
    }

    /// Throws away what was decoded ahead and goes on from `to`.
    pub fn seek(&mut self, to: Duration) {
        self.set_playing(to);
        self.generation += 1;
        // Drain before sending the command so even a fast restart keeps
        // the first frame of the new generation, recycling discarded buffers.
        while let Ok((_, frame)) = self.frames.try_recv() {
            let _ = self.commands.send(Command::Recycle(frame.bgra));
        }
        let _ = self.commands.send(Command::Seek(self.generation, to));
    }

    pub fn set_max_size(&self, max: (u32, u32)) {
        let _ = self.commands.send(Command::MaxSize(max));
    }

    /// The next decoded frame, if one is ready.
    pub fn try_frame(&self) -> Option<VideoFrame> {
        loop {
            match self.frames.try_recv() {
                Ok((generation, frame)) => {
                    if generation == self.generation {
                        let _ = self.commands.send(Command::Consumed);
                        return Some(frame);
                    }
                    let _ = self.commands.send(Command::Recycle(frame.bgra));
                }
                Err(_) => return None,
            }
        }
    }

    /// Every frame since the last seek has been decoded (some may still
    /// wait in [`Self::try_frame`]).
    pub fn decoded_all(&self) -> bool {
        self.ended.load(Ordering::Acquire) == self.generation + 1
    }
}

fn run(
    mut decoder: VideoDecoder,
    commands: Receiver<Command>,
    frames: SyncSender<(u64, VideoFrame)>,
    ended: Arc<AtomicU64>,
    playing: Arc<AtomicU64>,
) {
    let mut generation = 0;
    let mut done = false;
    // Applies a command; returns whether it was a seek.
    let apply = |decoder: &mut VideoDecoder,
                 command: Command,
                 generation: &mut u64,
                 done: &mut bool|
     -> bool {
        match command {
            Command::Consumed => false,
            Command::Recycle(buf) => {
                decoder.recycle(buf);
                false
            }
            Command::Seek(next, to) => {
                *generation = next;
                *done = false;
                if let Err(error) = decoder.seek(to) {
                    tracing::warn!("seeking a video failed: {error:#}");
                    *done = true;
                    ended.store(next + 1, Ordering::Release);
                }
                true
            }
            Command::MaxSize(max) => {
                decoder.set_max_size(max);
                false
            }
        }
    };
    loop {
        loop {
            match commands.try_recv() {
                Ok(command) => {
                    apply(&mut decoder, command, &mut generation, &mut done);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if done {
            match commands.recv() {
                Ok(command) => {
                    apply(&mut decoder, command, &mut generation, &mut done);
                    continue;
                }
                Err(_) => return,
            }
        }
        decoder.set_playing(Duration::from_micros(playing.load(Ordering::Relaxed)));
        match decoder.next_frame() {
            Ok(Some(frame)) => {
                let mut item = (generation, frame);
                loop {
                    match frames.try_send(item) {
                        Ok(()) => break,
                        Err(TrySendError::Disconnected(_)) => return,
                        Err(TrySendError::Full(back)) => {
                            item = back;
                            match commands.recv() {
                                Ok(command) => {
                                    if apply(&mut decoder, command, &mut generation, &mut done) {
                                        decoder.recycle(item.1.bgra);
                                        break;
                                    }
                                }
                                Err(_) => return,
                            }
                        }
                    }
                }
            }
            Ok(None) => {
                done = true;
                ended.store(generation + 1, Ordering::Release);
            }
            Err(error) => {
                tracing::warn!("decoding a video failed: {error:#}");
                done = true;
                ended.store(generation + 1, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::tests::test_video;
    use std::time::Instant;

    fn wait_for(stream: &VideoStream) -> VideoFrame {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(frame) = stream.try_frame() {
                return frame;
            }
            assert!(Instant::now() < deadline, "no frame came");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn sampling_skips_intermediate_frames_and_starts_over_on_loop() {
        let file = VideoFile::open(Arc::new(test_video(15, (64, 48), 10))).unwrap();
        let mut stream =
            VideoStream::start_sampled(file, Duration::ZERO, (32, 24), Duration::from_millis(80))
                .unwrap();
        for _ in 0..2 {
            for ms in (0..600).step_by(80) {
                let frame = wait_for(&stream);
                assert_eq!(frame.pts, Duration::from_millis(ms));
                assert_eq!((frame.width, frame.height), (32, 24));
            }
            stream.seek(Duration::ZERO);
        }
    }

    #[test]
    fn frames_come_in_order_and_a_seek_drops_the_old_ones() {
        let file = VideoFile::open(Arc::new(test_video(30, (64, 48), 10))).expect("opens");
        let mut stream = VideoStream::start(file, Duration::ZERO, (64, 48)).expect("starts");
        assert_eq!(stream.info().duration, Duration::from_millis(1200));
        assert_eq!(wait_for(&stream).pts, Duration::ZERO);
        assert_eq!(wait_for(&stream).pts, Duration::from_millis(40));
        stream.seek(Duration::from_millis(1000));
        assert_eq!(wait_for(&stream).pts, Duration::from_millis(1000));
        let mut last = Duration::ZERO;
        let deadline = Instant::now() + Duration::from_secs(20);
        while !(stream.decoded_all() && last == Duration::from_millis(1160)) {
            if let Some(frame) = stream.try_frame() {
                assert!(frame.pts > last || last.is_zero());
                last = frame.pts;
            }
            assert!(Instant::now() < deadline, "the end never came");
            thread::sleep(Duration::from_millis(1));
        }
        stream.set_max_size((16, 16));
        stream.seek(Duration::ZERO);
        let small = wait_for(&stream);
        assert_eq!(
            (small.pts, small.width, small.height),
            (Duration::ZERO, 16, 12)
        );
    }
}
