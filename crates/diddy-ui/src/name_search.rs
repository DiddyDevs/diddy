//! How names are compared when somebody searches for a person or a room: without case, accents
//! and lettering, so that "jose" finds "José" and "alice" finds "𝓐𝓵𝓲𝓬𝓮".

use std::ops::Range;

use unicode_normalization::UnicodeNormalization as _;

/// The letters a search reads for `c`; none for an accent that is a character of its own and for
/// characters one cannot see.
fn fold(c: char) -> impl Iterator<Item = char> {
    std::iter::once(c)
        .nfkd()
        .filter(|c| !is_accent(*c) && !is_invisible(*c))
        .flat_map(|c| plain_letters(c).chars().chain(other(c)))
        .flat_map(char::to_lowercase)
}

/// `c` unless [`plain_letters`] has something for it.
fn other(c: char) -> Option<char> {
    (plain_letters(c).is_empty()).then(|| from_box(c))
}

fn is_accent(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}

fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}'
        | '\u{fe0e}' | '\u{fe0f}' | '\u{feff}')
}

/// Letters that Unicode does not take apart: those with a stroke, and the small capitals people
/// write their names with.
fn plain_letters(c: char) -> &'static str {
    match c {
        'ß' | 'ẞ' => "ss",
        'æ' | 'Æ' => "ae",
        'œ' | 'Œ' => "oe",
        'ø' | 'Ø' => "o",
        'đ' | 'Đ' | 'ð' | 'Ð' => "d",
        'ł' | 'Ł' => "l",
        'þ' | 'Þ' => "th",
        'ı' => "i",
        'ᴀ' => "a",
        'ʙ' => "b",
        'ᴄ' => "c",
        'ᴅ' => "d",
        'ᴇ' => "e",
        'ꜰ' => "f",
        'ɢ' => "g",
        'ʜ' => "h",
        'ɪ' => "i",
        'ᴊ' => "j",
        'ᴋ' => "k",
        'ʟ' => "l",
        'ᴍ' => "m",
        'ɴ' => "n",
        'ᴏ' => "o",
        'ᴘ' => "p",
        'ꞯ' | 'ǫ' => "q",
        'ʀ' => "r",
        'ꜱ' => "s",
        'ᴛ' => "t",
        'ᴜ' => "u",
        'ᴠ' => "v",
        'ᴡ' => "w",
        'ʏ' => "y",
        'ᴢ' => "z",
        _ => "",
    }
}

/// The letter in a filled circle or box (🅐, 🅰), else `c`.
fn from_box(c: char) -> char {
    let code = u32::from(c);
    let letter = match code {
        0x1f150..=0x1f169 => code - 0x1f150,
        0x1f170..=0x1f189 => code - 0x1f170,
        _ => return c,
    };
    char::from_u32(u32::from('a') + letter).unwrap_or(c)
}

/// `text` as names are compared. Both sides of a comparison go through this.
pub fn folded(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.chars().flat_map(fold).collect()
}

/// [`folded`] without spaces, for where one types a name without them.
pub fn folded_word(text: &str) -> String {
    let mut text = folded(text);
    text.retain(|c| !c.is_whitespace());
    text
}

/// Where `text` contains `needle`, compared as [`folded`], in bytes of `text`.
pub fn ranges_of(text: &str, needle: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = folded(needle).chars().collect();
    // Each letter with the start of the character it stands for.
    let letters: Vec<(char, usize)> = text
        .char_indices()
        .flat_map(|(at, c)| fold(c).map(move |letter| (letter, at)))
        .collect();
    if needle.is_empty() {
        return Vec::new();
    }
    letters
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| window.iter().map(|(letter, _)| letter).eq(&needle))
        .map(|(first, window)| {
            let last = window.last().map_or(0, |(_, at)| *at);
            let end = letters[first + needle.len()..]
                .iter()
                .map(|(_, at)| *at)
                .find(|at| *at > last);
            letters[first].1..end.unwrap_or(text.len())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_accents_and_lettering_do_not_matter() {
        for (name, typed) in [
            ("Alice", "alice"),
            ("José", "jose"),
            ("Jose\u{301}", "josé"),
            ("Müller", "MULLER"),
            ("𝓐𝓵𝓲𝓬𝓮", "alice"),
            ("𝕬𝖑𝖎𝖈𝖊", "alice"),
            ("Ａｌｉｃｅ", "alice"),
            ("ᴀʟɪᴄᴇ", "alice"),
            ("🅐🅛🅘🅒🅔", "alice"),
            ("🅰🅻🅸🅲🅴", "alice"),
            ("Ali\u{200b}ce\u{fe0f}", "alice"),
            ("Łukasz Strauß", "lukasz strauss"),
            ("Дмитрий", "ДМИТРИЙ"),
            ("がんばれ", "がんばれ"),
        ] {
            assert_eq!(folded(name), folded(typed), "{name}");
        }
        assert_ne!(folded("がんばれ"), folded("かんばれ"));
        assert_eq!(folded_word("Anna  Meier"), "annameier");
    }

    #[test]
    fn a_match_is_marked_where_it_is_in_the_name() {
        assert_eq!(ranges_of("Grüße GRÜSSE", "grusse"), [0..7, 8..15]);
        assert_eq!(ranges_of("Der José", "jose"), vec![4..9]);
        assert_eq!(ranges_of("Jose\u{301}!", "jose"), vec![0..6]);
        assert_eq!(ranges_of("𝓐𝓵𝓲", "l"), vec![4..8]);
        assert!(ranges_of("abc", "").is_empty());
        assert!(ranges_of("abc", "abcd").is_empty());
    }
}
