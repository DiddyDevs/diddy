//! The background behind the app (Settings → Appearance → Background), as
//! the previous client's `components/custom-theme/CustomThemeEffects.tsx`
//! draws it: its default gradient, a picture or GIF over the whole window,
//! and the panels in front made translucent so it shows through.
//!
//! GPUI cannot play video, so a video file is kept in the settings but not
//! drawn.

use std::path::Path;

use diddy_core::settings::{GRADIENT_FROM_DEFAULT, GRADIENT_TO_DEFAULT, Settings, stored_color};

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

/// The gradient behind the app: two colours (`0xRRGGBB`) and the CSS angle in
/// degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gradient {
    pub from: u32,
    pub to: u32,
    pub angle: f32,
}

/// What is drawn behind the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppBackground {
    pub gradient: Option<Gradient>,
    /// The picture or GIF over the gradient, as a path on this device.
    pub image: Option<String>,
}

impl AppBackground {
    /// From the settings' "Gradient Background" with its colours and angle and
    /// "Image, GIF or Video".
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            gradient: settings.gradient_background.then(|| Gradient {
                from: stored_color(&settings.gradient_from, GRADIENT_FROM_DEFAULT),
                to: stored_color(&settings.gradient_to, GRADIENT_TO_DEFAULT),
                angle: f32::from(settings.gradient_angle),
            }),
            image: settings
                .background_file
                .as_deref()
                .filter(|path| media_kind(path) == Some(MediaKind::Image))
                .map(str::to_owned),
        }
    }

    /// Something is drawn, so the panels are translucent.
    pub fn is_shown(&self) -> bool {
        self.gradient.is_some() || self.image.is_some()
    }
}

/// Whether the settings' background file is a video, which has a sound and a
/// volume.
pub fn is_video(file: Option<&str>) -> bool {
    file.is_some_and(|path| media_kind(path) == Some(MediaKind::Video))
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

    fn settings(gradient: bool, file: Option<&str>) -> Settings {
        Settings {
            gradient_background: gradient,
            background_file: file.map(str::to_owned),
            ..Settings::default()
        }
    }

    #[test]
    fn only_pictures_and_the_gradient_are_drawn() {
        assert!(!AppBackground::from_settings(&settings(false, None)).is_shown());
        assert!(AppBackground::from_settings(&settings(true, None)).is_shown());
        let picture = AppBackground::from_settings(&settings(false, Some("/a/wall.jpg")));
        assert_eq!(picture.image.as_deref(), Some("/a/wall.jpg"));
        assert!(picture.is_shown());
        // A video is kept in the settings but draws nothing.
        let video = AppBackground::from_settings(&settings(false, Some("/a/clip.mp4")));
        assert_eq!(video, AppBackground::default());
        assert!(!video.is_shown());
        assert!(AppBackground::from_settings(&settings(true, Some("/a/clip.mp4"))).is_shown());
    }

    #[test]
    fn the_gradient_has_the_chosen_colours_and_angle() {
        let defaults = AppBackground::from_settings(&settings(true, None));
        assert_eq!(
            defaults.gradient,
            Some(Gradient {
                from: 0x1b0b2e,
                to: 0x0b1f3a,
                angle: 135.
            })
        );
        let chosen = AppBackground::from_settings(&Settings {
            gradient_background: true,
            gradient_from: "#ff0000".into(),
            gradient_to: "not a colour".into(),
            gradient_angle: 45,
            ..Settings::default()
        });
        let gradient = chosen.gradient.unwrap();
        assert_eq!((gradient.from, gradient.angle), (0xff0000, 45.));
        // A stored value that is no colour falls back to the default end.
        assert_eq!(gradient.to, 0x0b1f3a);
    }

    #[test]
    fn only_videos_have_a_sound() {
        assert!(is_video(Some("/a/clip.MP4")));
        assert!(!is_video(Some("/a/wall.gif")));
        assert!(!is_video(Some("/a/notes.txt")));
        assert!(!is_video(None));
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
