//! Frames that are decoded ahead and the choice of the one to show now.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

/// A decoded picture, ready to paint.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    /// When it is shown, from the start of the video.
    pub pts: Duration,
    pub width: u32,
    pub height: u32,
    /// `width * height` pixels, 4 bytes each, blue first.
    pub bgra: Vec<u8>,
}

impl fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoFrame")
            .field("pts", &self.pts)
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// Frames in the order they are shown.
#[derive(Debug, Default)]
pub struct FrameQueue {
    frames: VecDeque<VideoFrame>,
}

impl FrameQueue {
    pub fn push(&mut self, frame: VideoFrame) {
        // The decoder hands frames over in display order; one that is not
        // (a broken stream) goes where it belongs.
        let at = self
            .frames
            .iter()
            .rposition(|queued| queued.pts <= frame.pts)
            .map_or(0, |index| index + 1);
        self.frames.insert(at, frame);
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }

    /// The newest frame that is due at `position`, dropping it and the ones
    /// before it; `None` when the next frame is still ahead.
    pub fn take_due(&mut self, position: Duration) -> Option<VideoFrame> {
        let due = self.frames.iter().take_while(|f| f.pts <= position).count();
        let mut taken = None;
        for _ in 0..due {
            taken = self.frames.pop_front();
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ms: u64) -> VideoFrame {
        VideoFrame {
            pts: Duration::from_millis(ms),
            width: 2,
            height: 2,
            bgra: vec![0; 16],
        }
    }

    #[test]
    fn the_newest_due_frame_is_shown_and_late_ones_are_skipped() {
        let mut queue = FrameQueue::default();
        for ms in [0, 33, 66, 100] {
            queue.push(frame(ms));
        }
        assert_eq!(queue.take_due(Duration::from_millis(10)), Some(frame(0)));
        assert_eq!(queue.take_due(Duration::from_millis(20)), None);
        // Running late: 33 is skipped, 66 shown.
        assert_eq!(queue.take_due(Duration::from_millis(70)), Some(frame(66)));
        assert_eq!(queue.len(), 1);
        queue.clear();
        assert!(queue.is_empty());
    }

    #[test]
    fn frames_out_of_order_are_sorted_in() {
        let mut queue = FrameQueue::default();
        for ms in [0, 66, 33, 100, 50] {
            queue.push(frame(ms));
        }
        let order: Vec<_> = std::iter::from_fn(|| queue.frames.pop_front())
            .map(|f| f.pts.as_millis())
            .collect();
        assert_eq!(order, vec![0, 33, 50, 66, 100]);
    }
}
