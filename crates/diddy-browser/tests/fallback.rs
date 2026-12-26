//! Which characters are drawn with the browser's fonts: the rules `vendor/gpui_platform_web` adds to
//! GPUI's. That crate is not part of the workspace, so its own tests do not run.
#![cfg(not(target_family = "wasm"))]

use gpui_platform_web::canvas_fallback::classify_canvas_fallback;
use unicode_segmentation::UnicodeSegmentation;

/// The graphemes of `text` that would stay boxes, spaces left out.
fn left_out(text: &str) -> Vec<&str> {
    text.graphemes(true)
        .filter(|grapheme| *grapheme != " " && classify_canvas_fallback(grapheme).is_none())
        .collect()
}

#[test]
fn joined_emoji_are_drawn_in_colour() {
    for emoji in "🤷‍♂️ 🤦🏽‍♀️ 😮‍💨 😵‍💫 🙂‍↔️ 🧔‍♀️ 👨‍🦰 👩🏾‍🦽 🧑🏻‍🤝‍🧑🏿 👩‍❤️‍💋‍👨 👨‍👨‍👦 ❤️‍🔥 🏳️‍🌈 🏴‍☠️ 🐦‍⬛ ⛓️‍💥 👩‍💻".split(' ')
    {
        let drawn = classify_canvas_fallback(emoji);
        assert!(
            drawn.is_some_and(|drawn| drawn.is_emoji && drawn.emoji_presentation),
            "{emoji}"
        );
    }
}

#[test]
fn symbols_and_decorated_names_are_drawn() {
    let nothing: [&str; 0] = [];
    for text in [
        "𝓗𝓮𝓵𝓵𝓸 𝕎𝕠𝕣𝕝𝕕 𝐛𝐨𝐥𝐝 𝟙𝟚𝟛",
        "꧁ ꧂ ʕ • ᴥ • ʔ ◕ ‿ ◕ ︵ ◡",
        "∀ x ∈ ℝ ∃ ⟡ ⓘ ⠿ ☽ ✦ 🄰",
        "Ａ ｆ ｕ ꜱ ᛟ 𓂀 ⺀ ㄅ ｶ",
    ] {
        let text: String = text.chars().filter(|ch| !ch.is_ascii()).collect();
        assert_eq!(left_out(&text), nothing, "{text}");
    }
    // Letters with strokes and dots through them.
    assert_eq!(left_out("Z̷ a̶ l̴ g̵ ö̸"), nothing);
}

#[test]
fn scripts_that_need_a_font_are_left_to_one() {
    for text in ["ש", "م", "न", "क्ष", "ส", "ཀ", "ខ"] {
        assert_eq!(left_out(text), [text]);
    }
    for text in ["a", "\n", "\u{200d}", "\u{202e}", "\u{e000}", "👩\u{200d}"] {
        assert_eq!(classify_canvas_fallback(text), None, "{text:?}");
    }
}
