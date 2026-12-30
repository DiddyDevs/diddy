//! Names and other short texts that other people choose (display names,
//! room names, profile texts) are shown as they are, except for characters
//! that change the text around them without being seen themselves.
//!
//! A right-to-left override (U+202E) in a display name makes `Alice\u{202E}gnp.exe`
//! read as `Aliceexe.png`; a zero-width space makes two names that look the
//! same compare different; a trailing RLM pulls a truncation ellipsis to the
//! wrong side. These characters are dropped rather than marked: a name has no
//! use for them, and a visible marker would only be noise in every list.
//!
//! Joiners stay (U+200C, U+200D): scripts such as Persian need the
//! non-joiner, and emoji sequences (family, flags with tags) need the joiner.
//! Decisions use ids, never names, so this only affects what is shown.

use std::borrow::Cow;

/// Whether `c` is a format character that has no business in a name: the
/// bidirectional embeddings, overrides, isolates and marks, and characters
/// that take no space (zero-width space, word joiner, invisible operators,
/// soft hyphen, byte order mark, interlinear annotation, Hangul fillers).
pub fn is_hidden_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            // Deprecated bidi and shaping controls.
            | '\u{206A}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// `text` without [hidden format characters](is_hidden_format).
pub fn clean(text: &str) -> Cow<'_, str> {
    if text.chars().any(is_hidden_format) {
        Cow::Owned(text.chars().filter(|c| !is_hidden_format(*c)).collect())
    } else {
        Cow::Borrowed(text)
    }
}

/// [`clean`] for a name that may be missing; a name that is empty once
/// cleaned counts as missing, so the caller falls back to the user id.
pub fn clean_name(name: Option<&str>) -> Option<String> {
    let name = clean(name?);
    (!name.trim().is_empty()).then(|| name.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_isolates_and_marks_are_dropped() {
        assert_eq!(clean("Alice\u{202E}gnp.exe"), "Alicegnp.exe");
        assert_eq!(clean("\u{2067}Bob\u{2069}\u{200F}"), "Bob");
        assert_eq!(clean("ad\u{200B}min"), "admin");
        assert_eq!(clean("\u{FEFF}Carol\u{00AD}"), "Carol");
        assert_eq!(clean("Al\u{206A}ice\u{206F}"), "Alice");
    }

    #[test]
    fn ordinary_text_is_not_copied() {
        assert!(matches!(clean("Dora"), Cow::Borrowed("Dora")));
        assert!(matches!(clean("مرحبا"), Cow::Borrowed(_)));
    }

    #[test]
    fn joiners_of_scripts_and_emoji_stay() {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(clean(family), family);
        let persian = "می\u{200C}خواهم";
        assert_eq!(clean(persian), persian);
        let scotland = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}";
        assert_eq!(clean(scotland), scotland);
    }

    #[test]
    fn a_name_of_nothing_but_hidden_characters_is_missing() {
        assert_eq!(clean_name(Some("\u{3164}\u{200B}")), None);
        assert_eq!(clean_name(Some(" \u{202E} ")), None);
        assert_eq!(clean_name(None), None);
        assert_eq!(clean_name(Some("Eve\u{202E}")).as_deref(), Some("Eve"));
    }
}
