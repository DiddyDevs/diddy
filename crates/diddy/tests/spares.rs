//! Which textures of removed images are kept for the next image: a part of
//! `vendor/gpui_renderer_wgpu`. That crate is not part of the workspace, so its own tests do not
//! run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_renderer_wgpu/src/spares.rs"]
mod spares;

use std::time::{Duration, Instant};

use spares::{KEPT_FOR, Spares};

const MB: usize = 1 << 20;
const SMALL: (u32, u32) = (1280, 720);
const LARGE: (u32, u32) = (3840, 2160);

#[test]
fn a_video_goes_on_with_two_textures() {
    let mut spares = Spares::new();
    let mut made = 0;
    let mut shown = None;
    let start = Instant::now();
    for frame in 0..100 {
        let now = start + Duration::from_millis(33 * frame);
        // The next frame is there before the last one goes.
        let next = spares.take(&SMALL).unwrap_or_else(|| {
            made += 1;
            made
        });
        assert_ne!(shown, Some(next), "the frame on screen is written over");
        if let Some(last) = shown.replace(next) {
            assert!(!spares.keep(SMALL, 4 * MB, last, now));
        }
        assert!(!spares.drop_old(now));
    }
    assert_eq!(made, 2);
}

#[test]
fn only_a_texture_of_the_same_kind_is_used_again() {
    let mut spares = Spares::new();
    let now = Instant::now();
    spares.keep(SMALL, MB, "small", now);
    assert_eq!(spares.take(&LARGE), None);
    assert_eq!(spares.take(&SMALL), Some("small"));
    assert_eq!(spares.take(&SMALL), None);
}

#[test]
fn few_are_kept_and_the_oldest_goes_first() {
    let mut spares = Spares::new();
    let now = Instant::now();
    assert!(!spares.keep(SMALL, MB, "first", now));
    assert!(!spares.keep(SMALL, MB, "second", now));
    assert!(spares.keep(SMALL, MB, "third", now));
    assert_eq!(spares.take(&SMALL), Some("third"));
    assert_eq!(spares.take(&SMALL), Some("second"));
    assert_eq!(spares.take(&SMALL), None);

    // By size as well.
    assert!(!spares.keep(SMALL, 20 * MB, "first", now));
    assert!(spares.keep(LARGE, 20 * MB, "second", now));
    assert_eq!(spares.take(&SMALL), None);
    assert!(spares.keep(SMALL, 33 * MB, "too large", now));
    assert_eq!(spares.take(&SMALL), None);
    assert_eq!(spares.take(&LARGE), Some("second"));
}

#[test]
fn none_is_left_a_moment_after_the_video() {
    let mut spares = Spares::new();
    let start = Instant::now();
    let later = start + KEPT_FOR / 2;
    spares.keep(SMALL, MB, "first", start);
    spares.keep(SMALL, MB, "second", later);
    assert!(!spares.drop_old(later));
    assert!(spares.drop_old(start + KEPT_FOR));
    assert!(!spares.is_empty());
    assert!(spares.drop_old(later + KEPT_FOR));
    assert!(spares.is_empty());
    assert!(!spares.clear());

    spares.keep(SMALL, MB, "first", start);
    assert!(spares.clear());
    assert_eq!(spares.take(&SMALL), None);
}
