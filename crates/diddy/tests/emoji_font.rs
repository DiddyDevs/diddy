//! Which characters are drawn with the colour font on Linux: the rule that
//! `vendor/gpui_renderer_wgpu` adds to GPUI's text system. That crate is not
//! part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

use gpui_renderer_wgpu::is_emoji;

#[test]
fn every_emoji_a_text_font_may_have_is_coloured() {
    // Only emoji fonts have the characters behind the first plane.
    let signs =
        emojis::iter().filter(|emoji| emoji.as_str().starts_with(|first| first <= '\u{ffff}'));
    let plain: Vec<_> = signs.filter(|emoji| !is_emoji(emoji.as_str())).collect();
    assert!(plain.is_empty(), "{plain:?}");
}

#[test]
fn signs_of_the_text_stay_signs() {
    for text in [
        "❤",
        "☀",
        "⚠",
        "✓",
        "→",
        "©",
        "1",
        "#",
        "a\u{301}",
        "✔\u{fe0e}",
    ] {
        assert!(!is_emoji(text), "{text}");
    }
    for emoji in ["❤️", "❤️‍🔥", "1️⃣", "☝🏽", "⬜"] {
        assert!(is_emoji(emoji), "{emoji}");
    }
}
