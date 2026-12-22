//! The "Emoji" row of Settings → Appearance: which colour emoji font Diddy
//! draws emoji with, and what to say when there is none. The fonts are the
//! fallback list of [`crate::theme::EMOJI_FONTS`], tried in that order.

use crate::theme::EMOJI_FONTS;

/// The first font of the fallback list that is installed.
pub fn font_in_use(installed: &[String]) -> Option<&'static str> {
    EMOJI_FONTS
        .into_iter()
        .find(|font| installed.iter().any(|name| name == font))
}

/// Where the row is shown, for the hint on how to get a font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Linux,
    MacOs,
    Windows,
}

impl System {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// The title and the line under it.
pub fn row(in_use: Option<&str>, system: System) -> (String, String) {
    match in_use {
        Some(font) => (
            diddy_i18n::t!("Emoji: {{font}}", font = font).to_owned(),
            diddy_i18n::t!("Installed on this system and used to draw emoji.").to_owned(),
        ),
        None => (
            diddy_i18n::t!("Emoji: no colour emoji font").to_owned(),
            match system {
                System::Linux => {
                    diddy_i18n::t!(
                        "Not installed on this system, so emoji show without colour. Install Noto Color Emoji (the package is often called fonts-noto-color-emoji) and restart Diddy."
                    )
                }
                System::MacOs => {
                    diddy_i18n::t!(
                        "Apple Color Emoji was not found. It is part of macOS; reinstall or repair the system fonts."
                    )
                }
                System::Windows => {
                    diddy_i18n::t!(
                        "Segoe UI Emoji was not found. It is part of Windows 8.1 and later; install the Windows updates for it."
                    )
                }
            }
            .to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn the_first_installed_font_of_the_list_wins() {
        assert_eq!(
            font_in_use(&fonts(&["Inter", "Noto Color Emoji"])),
            Some("Noto Color Emoji")
        );
        assert_eq!(
            font_in_use(&fonts(&[
                "Noto Color Emoji",
                "Segoe UI Emoji",
                "Apple Color Emoji"
            ])),
            Some("Apple Color Emoji")
        );
        assert_eq!(font_in_use(&fonts(&["Inter", "Noto Emoji"])), None);
        assert_eq!(font_in_use(&[]), None);
    }

    #[test]
    fn the_row_names_the_font_or_how_to_get_one() {
        let (title, line) = row(Some("Noto Color Emoji"), System::Linux);
        assert_eq!(title, "Emoji: Noto Color Emoji");
        assert!(line.starts_with("Installed"));

        let (title, line) = row(None, System::Linux);
        assert_eq!(title, "Emoji: no colour emoji font");
        assert!(line.contains("fonts-noto-color-emoji"));
        assert!(row(None, System::MacOs).1.contains("Apple Color Emoji"));
        assert!(row(None, System::Windows).1.contains("Segoe UI Emoji"));
    }
}
