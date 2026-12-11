//! The background behind the app (Settings → Appearance → Background), as
//! the previous client's `components/custom-theme/CustomThemeEffects.tsx`
//! draws it: its default gradient, a picture or GIF over the whole window,
//! and the panels in front made translucent so it shows through.
//!
//! GPUI cannot play video, so a video file is kept in the settings but not
//! drawn.

use std::path::Path;

/// The previous client's default gradient (`DEFAULT_CUSTOM_THEME`): from
/// `#1B0B2E` to `#0B1F3A` at 135°.
pub const GRADIENT_FROM: u32 = 0x1b_0b_2e;
pub const GRADIENT_TO: u32 = 0x0b_1f_3a;
pub const GRADIENT_ANGLE: f32 = 135.;

/// How opaque the card is over a background: the previous client's default
/// `surfaceOpacity`.
pub const CARD_OPACITY: f32 = 0.8;
/// The room and member lists lie on the card, so their own fill only tints
/// it: together they cover 90 % of the background.
pub const SIDE_PANEL_OPACITY: f32 = 0.5;

/// What a background file is, by its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    /// A still picture or a GIF: drawn.
    Image,
    /// Kept, but not drawn.
    Video,
}

/// The kind of `path` by its extension, `None` for anything else.
pub fn media_kind(path: &str) -> Option<MediaKind> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" => Some(MediaKind::Image),
        "mp4" | "m4v" | "mov" | "webm" | "mkv" | "avi" | "ogv" => Some(MediaKind::Video),
        _ => None,
    }
}

/// What is drawn behind the app.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppBackground {
    pub gradient: bool,
    /// The picture or GIF over the gradient, as a path on this device.
    pub image: Option<String>,
}

impl AppBackground {
    /// From the settings' "Gradient Background" and "Image, GIF or Video".
    pub fn from_settings(gradient: bool, file: Option<&str>) -> Self {
        Self {
            gradient,
            image: file
                .filter(|path| media_kind(path) == Some(MediaKind::Image))
                .map(str::to_owned),
        }
    }

    /// Something is drawn, so the panels are translucent.
    pub fn is_shown(&self) -> bool {
        self.gradient || self.image.is_some()
    }
}

/// The settings page's line under the background: why a chosen file does
/// not show, if it does not.
pub fn file_hint(file: Option<&str>) -> Option<&'static str> {
    match media_kind(file?) {
        Some(MediaKind::Image) => None,
        Some(MediaKind::Video) => Some("Videos are not played yet: choose a picture or GIF."),
        None => Some("This file is not a picture: choose a PNG, JPEG, GIF or WebP file."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_told_apart_by_their_extension() {
        assert_eq!(media_kind("/home/a/wall.PNG"), Some(MediaKind::Image));
        assert_eq!(media_kind("C:\\Users\\a\\cat.gif"), Some(MediaKind::Image));
        assert_eq!(media_kind("clip.webm"), Some(MediaKind::Video));
        assert_eq!(media_kind("notes.txt"), None);
        assert_eq!(media_kind("no-extension"), None);
    }

    #[test]
    fn only_pictures_and_the_gradient_are_drawn() {
        assert!(!AppBackground::from_settings(false, None).is_shown());
        assert!(AppBackground::from_settings(true, None).is_shown());
        let picture = AppBackground::from_settings(false, Some("/a/wall.jpg"));
        assert_eq!(picture.image.as_deref(), Some("/a/wall.jpg"));
        assert!(picture.is_shown());
        // A video is kept in the settings but draws nothing.
        let video = AppBackground::from_settings(false, Some("/a/clip.mp4"));
        assert_eq!(video, AppBackground::default());
        assert!(!video.is_shown());
        assert!(AppBackground::from_settings(true, Some("/a/clip.mp4")).is_shown());
    }

    #[test]
    fn the_page_says_why_a_file_does_not_show() {
        assert_eq!(file_hint(None), None);
        assert_eq!(file_hint(Some("/a/wall.gif")), None);
        assert_eq!(
            file_hint(Some("/a/clip.mov")),
            Some("Videos are not played yet: choose a picture or GIF.")
        );
        assert!(file_hint(Some("/a/notes.txt")).is_some());
    }
}
