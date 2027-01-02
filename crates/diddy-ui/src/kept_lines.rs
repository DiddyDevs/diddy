//! Keeps the lines CoreText and DirectWrite shaped, for macOS, Windows, iPhone and iPad.
//!
//! GPUI keeps only the lines of the last frame, so a row of the timeline that was built past the
//! edge to measure it is shaped again when it shows. The text system of Linux and the browser
//! keeps more by itself (`vendor/gpui_renderer_wgpu`); the others are upstream's, and GPUI's
//! public traits are the way around them.

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "ios"))]
mod platform;
#[cfg(any(test, target_os = "macos", target_os = "windows", target_os = "ios"))]
mod text_system;

use std::rc::Rc;

use gpui::Platform;

/// `platform`, with a text system that keeps the lines it shaped where it does not do so itself.
pub fn keep_text_layouts(platform: Rc<dyn Platform>) -> Rc<dyn Platform> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "ios"))]
    let platform: Rc<dyn Platform> = Rc::new(platform::KeepingPlatform::new(platform));
    platform
}
