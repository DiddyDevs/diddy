//! Diddy patch: which monitor a window takes its frame rate from.
//!
//! Tested in `crates/diddy/tests/x11_monitor.rs`, as this crate is not part of the workspace.

use std::time::Duration;

/// A rectangle in the coordinates of the root window.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// The number of pixels both cover.
    fn overlap(self, other: Rect) -> u64 {
        let side = |start: i32, length: u32, other_start: i32, other_length: u32| {
            let end = i64::from(start) + i64::from(length);
            let other_end = i64::from(other_start) + i64::from(other_length);
            u64::try_from(end.min(other_end) - i64::from(start.max(other_start))).unwrap_or(0)
        };
        side(self.x, self.width, other.x, other.width)
            * side(self.y, self.height, other.y, other.height)
    }
}

/// An active CRTC: the part of the screen it shows and the time between two of its frames.
#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub area: Rect,
    pub frame: Duration,
}

/// The time between two frames of the monitor that shows most of `window`. The first monitor
/// wins a tie, as between mirrored ones, and stands in for a window no monitor shows.
pub fn frame_interval(monitors: &[Monitor], window: Rect) -> Option<Duration> {
    let mut best: Option<(u64, Duration)> = None;
    for monitor in monitors {
        let shown = window.overlap(monitor.area);
        if best.is_none_or(|(most, _)| shown > most) {
            best = Some((shown, monitor.frame));
        }
    }
    best.map(|(_, frame)| frame)
}
