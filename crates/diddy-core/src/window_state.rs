//! The main window's size, position and maximised state, kept across
//! restarts like the previous client did (`electron/lib/windowFit.cjs`).
//! A saved state from another display setup is moved back onto a screen.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// A rectangle in logical pixels: a window or the work area of a display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// What is written to the window state file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowState {
    pub fn rect(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }
}

/// Smallest side a saved window may have; anything smaller is a broken
/// state (the previous client once saved a 5×5 window) and is ignored.
const MIN_SAVED_SIDE: i32 = 200;

/// Parses a saved state; `None` for anything that is not a sane rectangle.
pub fn parse(raw: &str) -> Option<WindowState> {
    let state: WindowState = serde_json::from_str(raw).ok()?;
    (state.width >= MIN_SAVED_SIDE && state.height >= MIN_SAVED_SIDE).then_some(state)
}

/// Reads the state file; `None` when it is missing or broken.
pub fn load(path: &Path) -> Option<WindowState> {
    parse(&std::fs::read_to_string(path).ok()?)
}

pub fn save(path: &Path, state: &WindowState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string(state).map_err(std::io::Error::other)?;
    std::fs::write(path, json)
}

/// Fits a window into a work area: never larger than the area and fully
/// inside it.
pub fn fit_into_area(window: Rect, area: Rect) -> Rect {
    let width = window.width.min(area.width);
    let height = window.height.min(area.height);
    Rect {
        x: window
            .x
            .clamp(area.x, (area.x + area.width - width).max(area.x)),
        y: window
            .y
            .clamp(area.y, (area.y + area.height - height).max(area.y)),
        width,
        height,
    }
}

fn overlap(a: Rect, b: Rect) -> (i64, i64) {
    let x = (a.x as i64 + a.width as i64).min(b.x as i64 + b.width as i64)
        - (a.x as i64).max(b.x as i64);
    let y = (a.y as i64 + a.height as i64).min(b.y as i64 + b.height as i64)
        - (a.y as i64).max(b.y as i64);
    (x, y)
}

/// Where to open a saved window, given the work areas of all displays
/// (the first is the primary one). Like the previous client it goes on the
/// display it overlaps most, or the primary one when it overlaps none, and
/// is fitted into that display. `min` is the window's minimum size; a
/// display smaller than that keeps the minimum. `None` without displays.
pub fn restore(saved: Rect, areas: &[Rect], min: (i32, i32)) -> Option<Rect> {
    let primary = *areas.first()?;
    let area = areas
        .iter()
        .copied()
        .map(|area| {
            let (x, y) = overlap(saved, area);
            (area, if x > 0 && y > 0 { x * y } else { 0 })
        })
        .filter(|(_, shared)| *shared > 0)
        .max_by_key(|(_, shared)| *shared)
        .map_or(primary, |(area, _)| area);
    // Clamp the origin using the final size. Enlarging a small saved
    // window afterwards could put its right or bottom edge off screen.
    Some(fit_into_area(
        Rect {
            width: saved.width.max(min.0),
            height: saved.height.max(min.1),
            ..saved
        },
        Rect {
            width: area.width.max(min.0),
            height: area.height.max(min.1),
            ..area
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    const SIDE: Rect = Rect {
        x: 1920,
        y: 0,
        width: 1920,
        height: 1080,
    };
    const MIN: (i32, i32) = (720, 480);

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn parse_reads_a_saved_state() {
        let state = parse(r#"{"x":10,"y":20,"width":1200,"height":800,"maximized":true}"#);
        assert_eq!(
            state,
            Some(WindowState {
                x: 10,
                y: 20,
                width: 1200,
                height: 800,
                maximized: true,
            })
        );
    }

    #[test]
    fn parse_treats_a_missing_maximized_as_false() {
        let state = parse(r#"{"x":10,"y":20,"width":1200,"height":800}"#).unwrap();
        assert!(!state.maximized);
    }

    #[test]
    fn parse_rejects_broken_states() {
        assert_eq!(parse("not json"), None);
        assert_eq!(parse("null"), None);
        assert_eq!(parse(r#"{"x":1.5,"y":0,"width":800,"height":600}"#), None);
        assert_eq!(parse(r#"{"y":0,"width":800,"height":600}"#), None);
        // A collapsed window.
        assert_eq!(parse(r#"{"x":0,"y":0,"width":5,"height":5}"#), None);
    }

    #[test]
    fn fit_keeps_a_window_that_fits() {
        let window = rect(100, 100, 1000, 700);
        assert_eq!(fit_into_area(window, MAIN), window);
    }

    #[test]
    fn fit_shrinks_and_moves_a_window_bigger_than_the_area() {
        assert_eq!(
            fit_into_area(rect(-50, 300, 2500, 1400), MAIN),
            rect(0, 0, 1920, 1080)
        );
    }

    #[test]
    fn fit_pulls_a_window_back_inside() {
        assert_eq!(
            fit_into_area(rect(1500, 900, 1000, 700), MAIN),
            rect(920, 380, 1000, 700)
        );
    }

    #[test]
    fn restore_keeps_a_window_on_the_second_display() {
        let window = rect(2200, 50, 1000, 700);
        assert_eq!(restore(window, &[MAIN, SIDE], MIN), Some(window));
    }

    #[test]
    fn restore_moves_a_window_of_an_unplugged_display_to_the_primary() {
        assert_eq!(
            restore(rect(2200, 50, 1000, 700), &[MAIN], MIN),
            Some(rect(920, 50, 1000, 700))
        );
    }

    #[test]
    fn restore_picks_the_display_it_overlaps_most() {
        // Mostly on the second display, a little on the first.
        assert_eq!(
            restore(rect(1800, 100, 1000, 700), &[MAIN, SIDE], MIN),
            Some(rect(1920, 100, 1000, 700))
        );
    }

    #[test]
    fn restore_brings_back_a_window_far_off_screen() {
        assert_eq!(
            restore(rect(100, -5000, 1000, 700), &[MAIN, SIDE], MIN),
            Some(rect(100, 0, 1000, 700))
        );
    }

    #[test]
    fn restore_keeps_an_enlarged_window_inside_the_display() {
        assert_eq!(
            restore(rect(1500, 780, 420, 300), &[MAIN], MIN),
            Some(rect(1200, 600, 720, 480))
        );
    }

    #[test]
    fn restore_keeps_the_minimum_size_on_a_tiny_display() {
        let tiny = rect(0, 0, 640, 400);
        assert_eq!(
            restore(rect(0, 0, 1000, 700), &[tiny], MIN),
            Some(rect(0, 0, 720, 480))
        );
    }

    #[test]
    fn restore_needs_a_display() {
        assert_eq!(restore(rect(0, 0, 1000, 700), &[], MIN), None);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("window-state.json");
        let state = WindowState {
            x: -1200,
            y: 40,
            width: 1100,
            height: 750,
            maximized: false,
        };
        save(&path, &state).unwrap();
        assert_eq!(load(&path), Some(state));
        assert_eq!(load(&dir.path().join("missing.json")), None);
    }
}
