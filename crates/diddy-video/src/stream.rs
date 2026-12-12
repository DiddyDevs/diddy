//! The thread that decodes a playing video a few frames ahead of the screen.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{
    self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError,
};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};

use crate::decoder::{VideoDecoder, VideoFile, VideoInfo};
use crate::present::VideoFrame;

/// Frames decoded ahead: enough to ride out a slow frame, few enough that a
/// paused 1080p video does not hold much memory.
const AHEAD: usize = 4;
/// How often a thread with a full queue looks for new commands.
const POLL: Duration = Duration::from_millis(5);

enum Command {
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
    info: VideoInfo,
}

impl VideoStream {
    /// Starts decoding at the frame on screen at `start`, each frame fitting
    /// within `max_size` pixels.
    pub fn start(file: VideoFile, start: Duration, max_size: (u32, u32)) -> Result<Self> {
        let decoder = VideoDecoder::new(file, start, max_size)?;
        let info = decoder.info();
        let (commands, command_rx) = mpsc::channel();
        let (frame_tx, frames) = mpsc::sync_channel(AHEAD);
        let ended = Arc::new(AtomicU64::new(0));
        let thread_ended = ended.clone();
        thread::Builder::new()
            .name("diddy-video".into())
            .spawn(move || run(decoder, command_rx, frame_tx, thread_ended))
            .context("could not start the video decoder")?;
        Ok(Self {
            commands,
            frames,
            generation: 0,
            ended,
            info,
        })
    }

    pub fn info(&self) -> VideoInfo {
        self.info
    }

    /// Throws away what was decoded ahead and goes on from `to`.
    pub fn seek(&mut self, to: Duration) {
        self.generation += 1;
        let _ = self.commands.send(Command::Seek(self.generation, to));
        while self.frames.try_recv().is_ok() {}
    }

    pub fn set_max_size(&self, max: (u32, u32)) {
        let _ = self.commands.send(Command::MaxSize(max));
    }

    /// The next decoded frame, if one is ready.
    pub fn try_frame(&self) -> Option<VideoFrame> {
        loop {
            match self.frames.try_recv() {
                Ok((generation, frame)) if generation == self.generation => return Some(frame),
                Ok(_) => continue,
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
        match decoder.next_frame() {
            Ok(Some(frame)) => {
                let mut item = (generation, frame);
                loop {
                    match frames.try_send(item) {
                        Ok(()) => break,
                        Err(TrySendError::Disconnected(_)) => return,
                        Err(TrySendError::Full(back)) => {
                            item = back;
                            match commands.recv_timeout(POLL) {
                                Ok(command) => {
                                    if apply(&mut decoder, command, &mut generation, &mut done) {
                                        break;
                                    }
                                }
                                Err(RecvTimeoutError::Timeout) => {}
                                Err(RecvTimeoutError::Disconnected) => return,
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
