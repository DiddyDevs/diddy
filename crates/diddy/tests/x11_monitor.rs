//! Which monitor a window on X11 is paced by: the rule that `vendor/gpui_platform_linux` adds to
//! GPUI. That crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_platform_linux/src/linux/x11/monitor.rs"]
mod rules;

use rules::{Monitor, Rect, frame_interval};
use std::time::Duration;

const FAST: Duration = Duration::from_micros(6_944);
const SLOW: Duration = Duration::from_micros(16_666);

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// A 144 Hz monitor and, to its right, a 60 Hz one.
fn side_by_side() -> [Monitor; 2] {
    [
        Monitor {
            area: rect(0, 0, 2560, 1440),
            frame: FAST,
        },
        Monitor {
            area: rect(2560, 0, 1920, 1080),
            frame: SLOW,
        },
    ]
}

#[test]
fn a_window_takes_the_rate_of_its_monitor() {
    let monitors = side_by_side();
    assert_eq!(
        frame_interval(&monitors, rect(100, 100, 800, 600)),
        Some(FAST)
    );
    assert_eq!(
        frame_interval(&monitors, rect(3000, 100, 800, 600)),
        Some(SLOW)
    );
}

#[test]
fn a_window_over_two_monitors_takes_the_one_that_shows_most_of_it() {
    let monitors = side_by_side();
    assert_eq!(
        frame_interval(&monitors, rect(2000, 0, 800, 600)),
        Some(FAST)
    );
    assert_eq!(
        frame_interval(&monitors, rect(2300, 0, 800, 600)),
        Some(SLOW)
    );
}

#[test]
fn the_first_monitor_wins_a_tie() {
    let mirrored = [
        Monitor {
            area: rect(0, 0, 1920, 1080),
            frame: SLOW,
        },
        Monitor {
            area: rect(0, 0, 1920, 1080),
            frame: FAST,
        },
    ];
    assert_eq!(
        frame_interval(&mirrored, rect(10, 10, 800, 600)),
        Some(SLOW)
    );
}

#[test]
fn a_window_no_monitor_shows_takes_the_first() {
    let monitors = side_by_side();
    // Below the shorter monitor, and left of both.
    assert_eq!(
        frame_interval(&monitors, rect(3000, 1200, 800, 200)),
        Some(FAST)
    );
    assert_eq!(
        frame_interval(&monitors, rect(-900, 0, 800, 600)),
        Some(FAST)
    );
}

#[test]
fn without_a_monitor_there_is_no_rate() {
    assert_eq!(frame_interval(&[], rect(0, 0, 800, 600)), None);
}
