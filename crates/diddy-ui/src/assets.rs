use std::borrow::Cow;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};

/// Monochrome mark, drawn with `currentColor`.
pub const LOGO_MARK: &str = "brand/diddy-mark.svg";
pub const APP_ICON: &str = "brand/diddy-pink-rounded.svg";
pub const SPINNER: &str = "icons/spinner.svg";
pub const BELL_OFF: &str = "icons/bell-off.svg";
/// Presence shapes (filled circle, crescent, circle with a bar, ring), drawn
/// in the presence colours.
pub const STATUS_ONLINE: &str = "icons/status/online.svg";
pub const STATUS_IDLE: &str = "icons/status/idle.svg";
pub const STATUS_DND: &str = "icons/status/dnd.svg";
pub const STATUS_OFFLINE: &str = "icons/status/offline.svg";
/// Glyphs of bot and music cards the icon set does not have (the previous
/// client draws them inline in `BotCard.tsx` and `MusicCard.tsx`).
pub const CARD_PREV: &str = "icons/cards/prev.svg";
pub const CARD_SKIP: &str = "icons/cards/skip.svg";
pub const CARD_PLAY: &str = "icons/cards/play.svg";
pub const CARD_PAUSE: &str = "icons/cards/pause.svg";
pub const CARD_VOLUME: &str = "icons/cards/volume.svg";
pub const CARD_MORE: &str = "icons/cards/more.svg";
pub const CARD_MUSIC: &str = "icons/cards/music.svg";
pub const CARD_DASHBOARD: &str = "icons/cards/dashboard.svg";
pub const CARD_APPLE: &str = "icons/cards/apple.svg";
pub const CARD_PREVIEW_PLAY: &str = "icons/cards/preview-play.svg";
pub const CARD_PREVIEW_PAUSE: &str = "icons/cards/preview-pause.svg";
pub const CARD_EXTERNAL: &str = "icons/cards/external.svg";
/// The corners of the "Vines" profile frame, top left and bottom right
/// (full colour, drawn with `img`).
pub const VINE_CORNER: &str = "decor/vine-corner.svg";
pub const VINE_CORNER_FLIPPED: &str = "decor/vine-corner-flipped.svg";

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
    (
        STATUS_ONLINE,
        include_bytes!("../../../assets/icons/status/online.svg"),
    ),
    (
        STATUS_IDLE,
        include_bytes!("../../../assets/icons/status/idle.svg"),
    ),
    (
        STATUS_DND,
        include_bytes!("../../../assets/icons/status/dnd.svg"),
    ),
    (
        STATUS_OFFLINE,
        include_bytes!("../../../assets/icons/status/offline.svg"),
    ),
    (
        CARD_PREV,
        include_bytes!("../../../assets/icons/cards/prev.svg"),
    ),
    (
        CARD_SKIP,
        include_bytes!("../../../assets/icons/cards/skip.svg"),
    ),
    (
        CARD_PLAY,
        include_bytes!("../../../assets/icons/cards/play.svg"),
    ),
    (
        CARD_PAUSE,
        include_bytes!("../../../assets/icons/cards/pause.svg"),
    ),
    (
        CARD_VOLUME,
        include_bytes!("../../../assets/icons/cards/volume.svg"),
    ),
    (
        CARD_MORE,
        include_bytes!("../../../assets/icons/cards/more.svg"),
    ),
    (
        CARD_MUSIC,
        include_bytes!("../../../assets/icons/cards/music.svg"),
    ),
    (
        CARD_DASHBOARD,
        include_bytes!("../../../assets/icons/cards/dashboard.svg"),
    ),
    (
        CARD_APPLE,
        include_bytes!("../../../assets/icons/cards/apple.svg"),
    ),
    (
        CARD_PREVIEW_PLAY,
        include_bytes!("../../../assets/icons/cards/preview-play.svg"),
    ),
    (
        CARD_PREVIEW_PAUSE,
        include_bytes!("../../../assets/icons/cards/preview-pause.svg"),
    ),
    (
        CARD_EXTERNAL,
        include_bytes!("../../../assets/icons/cards/external.svg"),
    ),
    (
        VINE_CORNER,
        include_bytes!("../../../assets/decor/vine-corner.svg"),
    ),
    (
        VINE_CORNER_FLIPPED,
        include_bytes!("../../../assets/decor/vine-corner-flipped.svg"),
    ),
];

/// Every bundled file: the app's own SVGs and the old client's icon set.
fn all_files() -> impl Iterator<Item = &'static (&'static str, &'static [u8])> {
    FILES.iter().chain(crate::icons::ICON_FILES)
}

/// Family of the bundled monospace font (code, device ids, recovery keys).
/// `"monospace"` is not a family name GPUI can resolve.
pub const MONO_FONT: &str = "IBM Plex Mono";

/// Fonts compiled in, all SIL OFL 1.1 (`assets/fonts/LICENSE-*.txt`).
///
/// Inter is the previous client's UI font on Linux and Windows. GPUI has no
/// system UI font to rely on there: without a registered family every bold,
/// italic and semibold run silently draws as regular text. Registering the
/// family makes the look the same on every machine. macOS uses its own system
/// font (as the previous client did) and only takes the monospace family from
/// here. IBM Plex Mono stays for code until the old client's monospace
/// fallback chain is matched.
const FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../../assets/fonts/Inter-Italic.ttf"),
    include_bytes!("../../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../../../assets/fonts/Inter-BoldItalic.ttf"),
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
        Ok(all_files()
            .find(|(name, _)| *name == path)
            .map(|(_, data)| Cow::Borrowed(*data)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(all_files()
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
        for (path, _) in all_files() {
            let data = DiddyAssets.load(path).unwrap().expect(path);
            assert!(data.starts_with(b"<svg"), "{path}");
        }
        assert_eq!(DiddyAssets.list("brand/").unwrap().len(), 2);
        assert!(DiddyAssets.load("missing.svg").unwrap().is_none());
    }
}
