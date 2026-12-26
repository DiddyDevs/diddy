//! Which emoji the fonts of this machine have. A newer one is an empty box, and the picker would
//! offer a row of them on a system that is some years old.

use std::sync::OnceLock;

use emojis::{Emoji, UnicodeVersion};
use gpui::{TextRun, Window, px};

/// The oldest version of Unicode whose emoji no font here has; `None` if there is none, or
/// nothing is known about the fonts.
static MISSING: OnceLock<Option<UnicodeVersion>> = OnceLock::new();

/// Looks at the fonts, once. Call it before emoji are offered. Not at the start of the app, since
/// a font of all emoji takes a moment to load.
pub fn look_at_fonts(window: &Window) {
    // The browser client loads the font of an emoji only when it is on screen.
    if cfg!(target_family = "wasm") {
        return;
    }
    MISSING.get_or_init(|| {
        let missing = first_missing(|emoji| is_drawn(emoji, window));
        if let Some(version) = missing {
            let (major, minor) = (version.major(), version.minor());
            tracing::info!("no font has the emoji of Unicode {major}.{minor} and later");
        }
        missing
    });
}

/// Whether to offer `emoji`.
pub(super) fn is_offered(emoji: &Emoji) -> bool {
    is_older(emoji, MISSING.get().copied().flatten())
}

fn is_older(emoji: &Emoji, missing: Option<UnicodeVersion>) -> bool {
    missing.is_none_or(|missing| emoji.unicode_version() < missing)
}

fn is_drawn(emoji: &Emoji, window: &Window) -> bool {
    let text = emoji.as_str();
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .layout_line(text, px(16.), &[run], None);
    let mut glyphs = line
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter())
        .peekable();
    // Glyph 0 is the box of a font that lacks the character.
    glyphs.peek().is_some() && glyphs.all(|glyph| glyph.is_emoji && glyph.id.0 != 0)
}

/// The version after the newest one that has an emoji which is drawn. Fonts take over whole
/// versions, so one emoji of each will do. `None` if not a single one is drawn: then the fonts
/// are not what this expects, and hiding all emoji would be worse than a box.
fn first_missing(is_drawn: impl Fn(&Emoji) -> bool) -> Option<UnicodeVersion> {
    let mut samples = samples();
    samples.reverse();
    let newest = samples.iter().position(|emoji| is_drawn(emoji))?;
    let missing = samples.get(newest.checked_sub(1)?)?;
    Some(missing.unicode_version())
}

/// An emoji of every version that has one of a single character, from the oldest on. The others
/// are joined of older ones, and without a font for them those are drawn in a row.
fn samples() -> Vec<&'static Emoji> {
    let mut samples: Vec<_> = emojis::iter()
        .filter(|emoji| emoji.as_str().chars().count() == 1)
        .collect();
    samples.sort_by_key(|emoji| emoji.unicode_version());
    samples.dedup_by_key(|emoji| emoji.unicode_version());
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn_up_to(major: u32) -> Option<UnicodeVersion> {
        first_missing(|emoji| emoji.unicode_version().major() <= major)
    }

    fn get(emoji: &str) -> &'static Emoji {
        emojis::get(emoji).unwrap()
    }

    #[test]
    fn emoji_newer_than_the_font_are_not_offered() {
        // The font of Windows 10.
        let missing = drawn_up_to(12);
        assert_eq!(missing, Some(UnicodeVersion::new(13, 0)));
        assert!(is_older(get("😀"), missing));
        assert!(is_older(get("🥱"), missing));
        assert!(!is_older(get("🥲"), missing));
        // Joined, of 13.1: a face and some smoke next to it.
        assert!(!is_older(get("😮‍💨"), missing));
    }

    #[test]
    fn a_font_with_all_emoji_hides_none() {
        assert_eq!(first_missing(|_| true), None);
    }

    #[test]
    fn fonts_that_say_nothing_hide_none() {
        assert_eq!(first_missing(|_| false), None);
    }

    #[test]
    fn every_version_since_12_has_a_sample_that_is_not_joined() {
        let majors: Vec<_> = samples()
            .iter()
            .map(|emoji| emoji.unicode_version().major())
            .collect();
        for major in 12..=17 {
            assert!(majors.contains(&major), "{major}");
        }
    }
}
