//! Which font file has the characters of a script.
//!
//! The bundled fonts cover Latin, Greek and Cyrillic, and the browser draws
//! emoji and Chinese, Japanese and Korean with its own fonts. Everything else
//! is in `web/fonts`, one file per script, and loaded when a text needs it.

/// The blocks of a script in the Unicode character set, and its font.
const FONTS: &[(&[(char, char)], &str)] = &[
    (&[('\u{530}', '\u{58f}')], "NotoSansArmenian"),
    (
        &[('\u{590}', '\u{5ff}'), ('\u{fb1d}', '\u{fb4f}')],
        "NotoSansHebrew",
    ),
    (
        &[
            ('\u{600}', '\u{6ff}'),
            ('\u{750}', '\u{77f}'),
            ('\u{8a0}', '\u{8ff}'),
            ('\u{fb50}', '\u{fdff}'),
            ('\u{fe70}', '\u{fefe}'),
        ],
        "NotoSansArabic",
    ),
    (&[('\u{900}', '\u{97f}')], "NotoSansDevanagari"),
    (&[('\u{980}', '\u{9ff}')], "NotoSansBengali"),
    (&[('\u{a00}', '\u{a7f}')], "NotoSansGurmukhi"),
    (&[('\u{a80}', '\u{aff}')], "NotoSansGujarati"),
    (&[('\u{b80}', '\u{bff}')], "NotoSansTamil"),
    (&[('\u{c00}', '\u{c7f}')], "NotoSansTelugu"),
    (&[('\u{c80}', '\u{cff}')], "NotoSansKannada"),
    (&[('\u{d00}', '\u{d7f}')], "NotoSansMalayalam"),
    (&[('\u{d80}', '\u{dff}')], "NotoSansSinhala"),
    (&[('\u{e00}', '\u{e7f}')], "NotoSansThai"),
    (&[('\u{e80}', '\u{eff}')], "NotoSansLao"),
    (&[('\u{1000}', '\u{109f}')], "NotoSansMyanmar"),
    (
        &[('\u{10a0}', '\u{10ff}'), ('\u{1c90}', '\u{1cbf}')],
        "NotoSansGeorgian",
    ),
    (&[('\u{1200}', '\u{139f}')], "NotoSansEthiopic"),
    (&[('\u{1780}', '\u{17ff}')], "NotoSansKhmer"),
];

/// The address of the font with the characters of `text`, relative to the
/// page. `None` if there is none.
pub fn font_for(text: &str) -> Option<String> {
    let (_, name) = FONTS.iter().find(|(blocks, _)| {
        text.chars()
            .any(|ch| blocks.iter().any(|&(from, to)| (from..=to).contains(&ch)))
    })?;
    Some(format!("fonts/{name}-Regular.ttf"))
}

/// GPUI reports a missing glyph only once. Retry transient errors even if
/// nothing else in this script appears. Back off while the tab is offline.
#[cfg(any(test, target_family = "wasm"))]
pub(crate) fn retry_after(status: Option<u16>, attempt: u32) -> Option<std::time::Duration> {
    if matches!(status, Some(code @ 400..=499) if !matches!(code, 408 | 429)) {
        return None;
    }
    Some(std::time::Duration::from_secs(
        (1 << attempt.min(6)).min(60),
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;

    #[test]
    fn retries_missing_fonts_without_another_glyph() {
        use std::time::Duration;
        assert_eq!(retry_after(None, 0), Some(Duration::from_secs(1)));
        assert_eq!(retry_after(Some(503), 100), Some(Duration::from_secs(60)));
        assert!(retry_after(Some(429), 1).is_some());
        assert_eq!(retry_after(Some(404), 0), None);
    }

    #[test]
    fn a_character_asks_for_the_font_of_its_script() {
        let font = |text| font_for(text).unwrap_or_default();
        assert_eq!(font("ש"), "fonts/NotoSansHebrew-Regular.ttf");
        assert_eq!(font("م"), "fonts/NotoSansArabic-Regular.ttf");
        assert_eq!(font("नमः"), "fonts/NotoSansDevanagari-Regular.ttf");
        assert_eq!(font("สี"), "fonts/NotoSansThai-Regular.ttf");
        for bundled_or_the_browsers in ["a", "ж", "γ", "你", "한", "😮\u{200d}💨", ""] {
            assert_eq!(font_for(bundled_or_the_browsers), None);
        }
    }

    #[test]
    fn every_font_is_in_the_folder_and_none_is_left_over() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("web/fonts");
        let there: BTreeSet<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".ttf"))
            .collect();
        let known = FONTS
            .iter()
            .map(|(_, name)| format!("{name}-Regular.ttf"))
            .collect();
        assert_eq!(there, known);
    }
}
