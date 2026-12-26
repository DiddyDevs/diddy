use std::path::Path;
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;
#[cfg(not(target_family = "wasm"))]
use std::{fs, io};

use diddy_core::settings::{GRADIENT_FROM_DEFAULT, GRADIENT_TO_DEFAULT, Settings, stored_color};

/// What a background file is, by its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    /// A still picture or a GIF: drawn.
    Image,
    /// An H.264 or H.265 video in an MP4 or QuickTime container.
    Video,
}

/// The kind of `path` by its extension, `None` for anything else.
pub fn media_kind(path: &str) -> Option<MediaKind> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" => Some(MediaKind::Image),
        "mp4" | "m4v" | "mov" => Some(MediaKind::Video),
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
    pub video: Option<String>,
    /// Linear gain. Zero also means the sound is turned off.
    pub volume: f32,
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
            video: settings
                .background_file
                .as_ref()
                .filter(|path| is_video(Some(path)))
                .cloned(),
            volume: video_gain(settings.background_video_sound, settings.background_volume),
        }
    }

    /// With the files where they are now, see [`locate`].
    pub fn located(mut self, data: &Path) -> Self {
        for file in [&mut self.image, &mut self.video].into_iter().flatten() {
            *file = locate(file, data);
        }
        self
    }

    /// Something is drawn, so the panels are translucent.
    pub fn is_shown(&self) -> bool {
        self.gradient.is_some() || self.image.is_some() || self.video.is_some()
    }
}

/// The folder of a background that Diddy keeps itself, beside the settings.
const KEPT: &str = "background";

/// Where the background file of the settings is. One that Diddy keeps itself is noted from the
/// folder `data` on, as a phone gives that folder another name at every update.
pub fn locate(file: &str, data: &Path) -> String {
    if Path::new(file).starts_with(KEPT) {
        data.join(file).to_string_lossy().into_owned()
    } else {
        file.to_owned()
    }
}

/// Copies `chosen` into the folder `data` in place of the background kept there, and returns what
/// the settings note of it. `stamp` tells it from the one before, which may have the same name.
#[cfg(not(target_family = "wasm"))]
pub fn keep(chosen: &Path, data: &Path, stamp: u128) -> io::Result<String> {
    let name = chosen.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let folder = PathBuf::from(KEPT).join(stamp.to_string());
    fs::create_dir_all(data.join(&folder))?;
    fs::copy(chosen, data.join(&folder).join(name))?;
    for other in fs::read_dir(data.join(KEPT))? {
        let other = other?.path();
        if other != data.join(&folder) {
            // Only takes up room.
            let _ = fs::remove_dir_all(other);
        }
    }
    Ok(folder.join(name).to_string_lossy().into_owned())
}

/// Deletes the background kept in the folder `data`, if there is one.
#[cfg(not(target_family = "wasm"))]
pub fn forget(data: &Path) {
    let _ = fs::remove_dir_all(data.join(KEPT));
}

fn video_gain(sound: bool, volume: u8) -> f32 {
    if sound {
        f32::from(volume.min(100)) / 100.
    } else {
        0.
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
        Some(MediaKind::Video) => Some(diddy_i18n::t!(
            "Use H.264 or H.265 video in MP4 or MOV format up to 128 MiB. Playback pauses when the window is inactive."
        )),
        None => Some(diddy_i18n::t!(
            "Choose a picture, GIF, or an H.264 or H.265 video in an MP4 or MOV file."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_told_apart_by_their_extension() {
        assert_eq!(media_kind("/home/a/wall.PNG"), Some(MediaKind::Image));
        assert_eq!(media_kind("C:\\Users\\a\\cat.gif"), Some(MediaKind::Image));
        assert_eq!(media_kind("clip.webm"), None);
        assert_eq!(media_kind("clip.m4v"), Some(MediaKind::Video));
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
    fn a_kept_background_is_found_after_the_data_moved() {
        let dir = tempfile::tempdir().unwrap();
        let (before, after) = (dir.path().join("before"), dir.path().join("after"));
        let chosen = dir.path().join("wall.png");
        fs::write(&chosen, "first").unwrap();
        let first = keep(&chosen, &before, 1).unwrap();
        assert_eq!(fs::read(locate(&first, &before)).unwrap(), b"first");

        // Another picture of the same name is another background, and the first one is gone.
        fs::write(&chosen, "second").unwrap();
        let second = keep(&chosen, &before, 2).unwrap();
        assert_ne!(first, second);
        assert!(!Path::new(&locate(&first, &before)).exists());

        fs::remove_file(&chosen).unwrap();
        fs::rename(&before, &after).unwrap();
        assert_eq!(fs::read(locate(&second, &after)).unwrap(), b"second");

        forget(&after);
        assert!(!Path::new(&locate(&second, &after)).exists());
        forget(&after);
    }

    #[test]
    fn a_background_that_cannot_be_copied_leaves_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = dir.path().join("wall.png");
        fs::write(&chosen, "first").unwrap();
        let first = keep(&chosen, dir.path(), 1).unwrap();
        assert!(keep(&dir.path().join("gone.png"), dir.path(), 2).is_err());
        assert_eq!(fs::read(locate(&first, dir.path())).unwrap(), b"first");
    }

    #[test]
    fn a_background_on_a_computer_stays_where_it_is() {
        for file in ["/home/a/background/wall.png", "C:\\Users\\a\\wall.png"] {
            assert_eq!(locate(file, Path::new("/data")), file);
        }
    }

    #[test]
    fn supported_backgrounds_make_the_panels_translucent() {
        assert!(!AppBackground::from_settings(&settings(false, None)).is_shown());
        assert!(AppBackground::from_settings(&settings(true, None)).is_shown());
        let picture = AppBackground::from_settings(&settings(false, Some("/a/wall.jpg")));
        assert_eq!(picture.image.as_deref(), Some("/a/wall.jpg"));
        assert!(picture.is_shown());
        let video = AppBackground::from_settings(&settings(false, Some("/a/clip.mp4")));
        assert_eq!(video.video.as_deref(), Some("/a/clip.mp4"));
        assert_eq!(video.image, None);
        assert!(video.is_shown());
        assert!(
            !AppBackground::from_settings(&settings(false, Some("unsupported.mkv"))).is_shown()
        );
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
    fn disabled_sound_is_silent_and_stored_volume_is_bounded() {
        assert_eq!(video_gain(false, 80), 0.);
        assert_eq!(video_gain(true, 0), 0.);
        assert_eq!(video_gain(true, 25), 0.25);
        assert_eq!(video_gain(true, 255), 1.);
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
        assert!(file_hint(Some("/a/clip.mov")).unwrap().contains("H.264"));
        assert!(file_hint(Some("/a/notes.txt")).is_some());
    }
}
