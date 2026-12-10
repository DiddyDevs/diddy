use std::borrow::Cow;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};

/// Monochrome mark, drawn with `currentColor`.
pub const LOGO_MARK: &str = "brand/diddy-mark.svg";
pub const APP_ICON: &str = "brand/diddy-pink-rounded.svg";
pub const SPINNER: &str = "icons/spinner.svg";
pub const BELL_OFF: &str = "icons/bell-off.svg";

const FILES: &[(&str, &[u8])] = &[
    (
        LOGO_MARK,
        include_bytes!("../../../assets/icons/diddy-mark.svg"),
    ),
    (
        APP_ICON,
        include_bytes!("../../../assets/icons/diddy-pink-rounded.svg"),
    ),
    (SPINNER, include_bytes!("../../../assets/icons/spinner.svg")),
    (
        BELL_OFF,
        include_bytes!("../../../assets/icons/bell-off.svg"),
    ),
];

/// Family of the bundled monospace font (code, device ids, recovery keys).
/// `"monospace"` is not a family name GPUI can resolve.
pub const MONO_FONT: &str = "IBM Plex Mono";

/// Fonts compiled in, all SIL OFL 1.1 (`assets/fonts/LICENSE.txt`).
///
/// GPUI's Linux text system maps the system UI font to "IBM Plex Sans" and
/// has no generic family fallback: without it installed every bold, italic
/// and semibold run silently drew as regular text. Registering the family
/// makes the look the same on every machine. macOS and Windows use their own
/// system UI font and only take the monospace family from here.
const FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-Italic.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-Bold.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-BoldItalic.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Bold.ttf"),
];

/// Makes the bundled fonts available to the text system. Call before the
/// first window is opened.
pub fn register_fonts(cx: &App) {
    let fonts = FONTS.iter().map(|data| Cow::Borrowed(*data)).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("registering the bundled fonts failed: {err:#}");
    }
}

/// Everything is compiled in, so the binary runs without an assets folder.
pub struct DiddyAssets;

impl AssetSource for DiddyAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, data)| Cow::Borrowed(*data)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_are_truetype_and_include_the_monospace_family() {
        for data in FONTS {
            assert_eq!(data[..4], [0, 1, 0, 0], "not a TrueType font");
        }
        let mono = FONTS.iter().filter(|data| {
            data.windows(MONO_FONT.len())
                .any(|window| window == MONO_FONT.as_bytes())
        });
        assert_eq!(mono.count(), 2);
    }

    #[test]
    fn assets_are_svgs() {
        for (path, _) in FILES {
            let data = DiddyAssets.load(path).unwrap().expect(path);
            assert!(data.starts_with(b"<svg"), "{path}");
        }
        assert_eq!(DiddyAssets.list("brand/").unwrap().len(), 2);
        assert!(DiddyAssets.load("missing.svg").unwrap().is_none());
    }
}
