//! User preferences, stored as `settings.json` in the data directory.
//!
//! The UI applies the theme mode, accent and text size. Everything else
//! (compact layout, typing notifications, read receipts, system notifications)
//! is stored and exposed for the features that read it later. Changing those
//! fields has no effect yet.
//!
//! Loading is forward compatible: unknown keys are ignored, missing keys take
//! their defaults, and unknown enum values fall back to the default variant, so
//! a file written by a newer version still loads in an older one.

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize};

pub const FONT_SCALE_MIN: u16 = 90;
pub const FONT_SCALE_MAX: u16 = 130;
pub const FONT_SCALE_DEFAULT: u16 = 100;
/// Step of the font size buttons, in percent.
pub const FONT_SCALE_STEP: u16 = 5;

/// Clamps a font size in percent to [`FONT_SCALE_MIN`]..=[`FONT_SCALE_MAX`].
pub fn clamp_font_scale(percent: i32) -> u16 {
    percent.clamp(FONT_SCALE_MIN.into(), FONT_SCALE_MAX.into()) as u16
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Light,
    Dark,
    /// Follows the operating system's light or dark appearance. Last, because
    /// `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    System,
}

/// Accent presets. The colour values live in the UI, so the stored file only
/// names a preset and stays valid if the palette changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    Blue,
    Green,
    Violet,
    Orange,
    /// The Diddy brand colour. Last, because `serde(other)` must be; unknown
    /// values map here.
    #[default]
    #[serde(other)]
    Pink,
}

impl Accent {
    pub const ALL: [Accent; 5] = [
        Accent::Pink,
        Accent::Blue,
        Accent::Green,
        Accent::Violet,
        Accent::Orange,
    ];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme_mode: ThemeMode,
    pub accent: Accent,
    /// Text size in percent of the default size.
    #[serde(deserialize_with = "deserialize_font_scale")]
    pub font_scale: u16,
    /// Denser message rows. Stored only, the timeline does not read it yet.
    pub compact_layout: bool,
    /// Stored only, not sent yet.
    pub send_typing_notifications: bool,
    /// Stored only, not sent yet.
    pub send_read_receipts: bool,
    /// Stored only, no system notifications yet.
    pub show_notifications: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::default(),
            accent: Accent::default(),
            font_scale: FONT_SCALE_DEFAULT,
            compact_layout: false,
            send_typing_notifications: true,
            send_read_receipts: true,
            show_notifications: true,
        }
    }
}

// Out-of-range sizes from a hand-edited file are clamped instead of rejected.
fn deserialize_font_scale<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let percent = i32::deserialize(deserializer)?;
    Ok(clamp_font_scale(percent))
}

/// Missing file means defaults. Corrupt JSON is an error, so the caller can
/// tell the user instead of silently discarding their choices.
pub fn load(path: &Path) -> Result<Settings> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    serde_json::from_slice(&data)
        .with_context(|| format!("{} is not valid settings", path.display()))
}

/// Writes atomically, like the session file, so a crash never leaves a
/// half-written settings file behind.
pub fn save(path: &Path, settings: &Settings) -> Result<()> {
    let dir = path
        .parent()
        .context("settings file has no parent directory")?;
    fs::create_dir_all(dir)?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(settings)?)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::random_string;

    fn temp_path() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("diddy-settings-{}", random_string(8)));
        dir.join("settings.json")
    }

    #[test]
    fn defaults_match_the_documented_values() {
        let settings = Settings::default();
        assert_eq!(settings.theme_mode, ThemeMode::System);
        assert_eq!(settings.accent, Accent::Pink);
        assert_eq!(settings.font_scale, 100);
        assert!(!settings.compact_layout);
        assert!(settings.send_typing_notifications);
        assert!(settings.send_read_receipts);
        assert!(settings.show_notifications);
    }

    #[test]
    fn missing_file_loads_defaults() {
        let path = temp_path();
        assert_eq!(load(&path).unwrap(), Settings::default());
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_path();
        let settings = Settings {
            theme_mode: ThemeMode::Dark,
            accent: Accent::Violet,
            font_scale: 120,
            compact_layout: true,
            send_typing_notifications: false,
            send_read_receipts: false,
            show_notifications: false,
        };
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap(), settings);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let settings: Settings =
            serde_json::from_str(r#"{"theme_mode":"light","from_the_future":{"a":1}}"#).unwrap();
        assert_eq!(settings.theme_mode, ThemeMode::Light);
        assert_eq!(settings.accent, Accent::Pink);
    }

    #[test]
    fn missing_keys_take_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"font_scale":110}"#).unwrap();
        assert_eq!(settings.font_scale, 110);
        assert_eq!(
            settings,
            Settings {
                font_scale: 110,
                ..Settings::default()
            }
        );
        assert_eq!(
            serde_json::from_str::<Settings>("{}").unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn unknown_enum_values_fall_back_to_default() {
        let settings: Settings =
            serde_json::from_str(r#"{"theme_mode":"sepia","accent":"teal"}"#).unwrap();
        assert_eq!(settings.theme_mode, ThemeMode::System);
        assert_eq!(settings.accent, Accent::Pink);
    }

    #[test]
    fn font_scale_is_clamped() {
        for (input, expected) in [
            (500, 130),
            (131, 130),
            (10, 90),
            (-5, 90),
            (90, 90),
            (100, 100),
        ] {
            let settings: Settings =
                serde_json::from_str(&format!(r#"{{"font_scale":{input}}}"#)).unwrap();
            assert_eq!(settings.font_scale, expected, "input {input}");
        }
        assert_eq!(clamp_font_scale(i32::MAX), FONT_SCALE_MAX);
        assert_eq!(clamp_font_scale(i32::MIN), FONT_SCALE_MIN);
    }

    #[test]
    fn corrupt_file_is_an_error() {
        let path = temp_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ not json").unwrap();
        assert!(load(&path).is_err());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
