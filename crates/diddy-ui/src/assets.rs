use std::borrow::Cow;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};

/// Monochrome mark, drawn with `currentColor`.
pub const LOGO_MARK: &str = "brand/diddy-mark.svg";
pub const CREW: &str = "brand/crew.webp";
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
    (CREW, include_bytes!("../../../assets/brand/crew.webp")),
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

/// The size, in logical pixels, that full-colour SVGs are drawn at (at most).
/// `img` rasterises an SVG at twice the size written in the file, however
/// small it is drawn, and keeps those pixels in RAM and again on the GPU: the
/// 1024 px app icon took 16 MiB twice for a 70 px logo. Icons drawn with
/// `svg` are rasterised at their drawn size and need no entry.
const DRAWN_SIZES: &[(&str, u32, u32)] = &[
    (APP_ICON, 96, 96),
    (VINE_CORNER, 300, 200),
    (VINE_CORNER_FLIPPED, 300, 200),
];

/// `svg` with another `width` and `height` on its root element; the `viewBox`
/// scales the drawing. `None` if the root element lacks one of them.
fn with_size(svg: &str, width: u32, height: u32) -> Option<String> {
    let root_end = svg.find('>')?;
    let (root, rest) = svg.split_at(root_end);
    let mut root = root.to_owned();
    for (name, value) in [("width", width), ("height", height)] {
        let attribute = format!(" {name}=\"");
        let start = root.find(&attribute)? + attribute.len();
        let end = start + root[start..].find('"')?;
        root.replace_range(start..end, &value.to_string());
    }
    Some(root + rest)
}

/// The file as the renderer should see it, see [`DRAWN_SIZES`].
fn sized(path: &str, data: &'static [u8]) -> Cow<'static, [u8]> {
    DRAWN_SIZES
        .iter()
        .find(|(name, ..)| *name == path)
        .and_then(|&(_, width, height)| with_size(std::str::from_utf8(data).ok()?, width, height))
        .map_or(Cow::Borrowed(data), |svg| Cow::Owned(svg.into_bytes()))
}

fn all_files() -> impl Iterator<Item = &'static (&'static str, &'static [u8])> {
    FILES.iter().chain(crate::icons::ICON_FILES)
}

/// Family of the bundled monospace font (code, device ids, recovery keys).
/// `"monospace"` is not a family name GPUI can resolve.
pub const MONO_FONT: &str = "IBM Plex Mono";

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
            .map(|(name, data)| sized(name, data)))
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
    fn full_colour_svgs_are_rasterised_at_their_drawn_size() {
        for &(path, width, height) in DRAWN_SIZES {
            let data = DiddyAssets.load(path).unwrap().expect(path);
            let svg = std::str::from_utf8(&data).unwrap();
            let root = &svg[..svg.find('>').unwrap()];
            assert!(root.contains(&format!(" width=\"{width}\"")), "{root}");
            assert!(root.contains(&format!(" height=\"{height}\"")), "{root}");
            assert!(root.contains(" viewBox=\""), "{root}");
        }
        assert_eq!(with_size("<svg viewBox=\"0 0 1 1\"></svg>", 1, 1), None);
    }

    #[test]
    fn the_crew_is_a_webp_and_the_icons_are_svgs() {
        for (path, _) in all_files() {
            let data = DiddyAssets.load(path).unwrap().expect(path);
            if *path == CREW {
                assert_eq!(
                    image::guess_format(&data).unwrap(),
                    image::ImageFormat::WebP
                );
            } else {
                assert!(data.starts_with(b"<svg"), "{path}");
            }
        }
        assert_eq!(DiddyAssets.list("brand/").unwrap().len(), 3);
        assert!(DiddyAssets.load("missing.svg").unwrap().is_none());
    }
}
