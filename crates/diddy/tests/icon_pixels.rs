//! The pixels of a window icon on Wayland: the rule that `vendor/gpui_platform_linux` adds to GPUI.
//! That crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_platform_linux/src/linux/wayland/icon_pixels.rs"]
mod rules;

use rules::argb8888;

#[test]
fn a_pixel_is_blue_green_red_alpha() {
    assert_eq!(argb8888(&[1, 2, 3, 255], 1), Some(vec![3, 2, 1, 255]));
}

#[test]
fn colours_fade_with_the_alpha() {
    let rgba = [
        [255, 255, 255, 0],
        [255, 100, 1, 128],
        [255, 255, 255, 255],
        [0, 0, 0, 200],
    ];
    let shown = [
        [0, 0, 0, 0],
        [1, 50, 128, 128],
        [255, 255, 255, 255],
        [0, 0, 0, 200],
    ];
    assert_eq!(argb8888(rgba.as_flattened(), 2), Some(shown.concat()));
}

#[test]
fn only_squares_are_icons() {
    assert_eq!(argb8888(&[0; 8], 1), None);
    assert_eq!(argb8888(&[0; 8], 2), None);
    assert_eq!(argb8888(&[], 0), None);
}
