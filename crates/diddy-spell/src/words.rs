//! Which words of a composer text are spell checked.
//!
//! Left out: code (inline and fenced), links and email addresses, mentions,
//! room addresses, `:emoji:` shortcodes, a leading `/command` or `!botcommand`,
//! words with digits, dots or underscores (version numbers, file names,
//! identifiers), and words in another script than the dictionaries'. Markdown
//! markers such as `*` and `_` around a word do not hide it.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// Byte ranges of the words to check, in order.
pub fn checkable(text: &str) -> Vec<Range<usize>> {
    let code = code_ranges(text);
    let mut words = Vec::new();
    for token in tokens(text) {
        if skip_token(text, token.clone()) || code.iter().any(|c| overlaps(c, &token)) {
            continue;
        }
        let slice = &text[token.clone()];
        for (offset, word) in slice.unicode_word_indices() {
            let start = token.start + offset;
            if let Some(range) = trim_markers(word, start)
                && is_word(&text[range.clone()])
            {
                words.push(range);
            }
        }
    }
    words
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Whitespace-separated pieces of `text`.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = None;
    for (index, ch) in text.char_indices() {
        match (ch.is_whitespace(), start) {
            (true, Some(s)) => {
                out.push(s..index);
                start = None;
            }
            (false, None) => start = Some(index),
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push(s..text.len());
    }
    out
}

/// Case-insensitive ASCII prefix match without allocating a lowercase copy.
fn starts_with_ascii_ignore_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Pieces that are not prose: links, addresses, mentions, commands, emoji.
fn skip_token(text: &str, token: Range<usize>) -> bool {
    let piece = &text[token.clone()];
    let at_start = text[..token.start].trim().is_empty();
    piece.contains("://")
        || starts_with_ascii_ignore_case(piece, "www.")
        || starts_with_ascii_ignore_case(piece, "mailto:")
        // Mentions, user IDs and email addresses.
        || piece.contains('@')
        // Room aliases and IDs (`#room:server`, `!id:server`).
        || ((piece.starts_with('#') || piece.starts_with('!')) && piece.contains(':'))
        // `/me waves`, `!help`: the command itself, not what follows.
        || (at_start && (piece.starts_with('/') || piece.starts_with('!')))
        // `:smile:` and a shortcode being typed.
        || piece.starts_with(':')
}

/// `word` at byte `start` without Markdown underscores around it.
fn trim_markers(word: &str, start: usize) -> Option<Range<usize>> {
    let trimmed_start = word.len() - word.trim_start_matches('_').len();
    let inner = word.trim_matches('_');
    (!inner.is_empty()).then(|| start + trimmed_start..start + trimmed_start + inner.len())
}

/// Whether a segment is a word worth checking.
fn is_word(word: &str) -> bool {
    word.chars().any(char::is_alphabetic)
        && !word
            .chars()
            .any(|ch| ch.is_numeric() || ch == '_' || ch == '.' || is_foreign(ch))
}

/// Whether `ch` is a letter of a script no bundled dictionary has a word in:
/// all of them are in Latin letters, so every word in Cyrillic, Greek or
/// Chinese would count as misspelled.
fn is_foreign(ch: char) -> bool {
    let latin = matches!(ch, '\0'..='\u{24f}' | '\u{1e00}'..='\u{1eff}');
    ch.is_alphabetic() && !latin
}

/// Byte ranges of code: fenced blocks (to their closing fence, or the end of
/// the text while one is open) and inline spans between equal backtick runs.
fn code_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut fence_start: Option<usize> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let is_fence = line.trim_start().starts_with("```");
        match fence_start {
            Some(start) if is_fence => {
                out.push(start..offset + line.len());
                fence_start = None;
            }
            Some(_) => {}
            None if is_fence => fence_start = Some(offset),
            None => out.extend(inline_code(line, offset)),
        }
        offset += line.len();
    }
    if let Some(start) = fence_start {
        out.push(start..text.len());
    }
    out
}

/// Inline code spans of one line that starts at byte `base`.
fn inline_code(line: &str, base: usize) -> Vec<Range<usize>> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'`' {
            index += 1;
            continue;
        }
        let run = bytes[index..].iter().take_while(|&&b| b == b'`').count();
        let open = index;
        let mut search = open + run;
        let mut closed = None;
        while search < bytes.len() {
            if bytes[search] == b'`' {
                let close = bytes[search..].iter().take_while(|&&b| b == b'`').count();
                if close == run {
                    closed = Some(search + close);
                    break;
                }
                search += close;
            } else {
                search += 1;
            }
        }
        match closed {
            Some(end) => {
                out.push(base + open..base + end);
                index = end;
            }
            None => index = open + run,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<&str> {
        checkable(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn plain_prose_is_split_into_words() {
        assert_eq!(
            words("Hello, don't wörry — it's fine."),
            ["Hello", "don't", "wörry", "it's", "fine"]
        );
        assert_eq!(words("E-Mail an Gabi"), ["E", "Mail", "an", "Gabi"]);
        assert!(words("").is_empty());
        assert!(words("   \n ").is_empty());
    }

    #[test]
    fn markdown_markers_do_not_hide_words() {
        assert_eq!(
            words("**bold** _italic_ ~~gone~~ ||secret||"),
            ["bold", "italic", "gone", "secret"]
        );
        assert_eq!(words("> quoted text"), ["quoted", "text"]);
    }

    #[test]
    fn scripts_without_a_dictionary_are_not_checked() {
        assert_eq!(
            words("привет γειά 你好 こんにちは 안녕 שלום مرحبا नमस्ते"),
            Vec::<&str>::new()
        );
        assert_eq!(words("Mixed 与中文 text"), ["Mixed", "text"]);
        assert_eq!(
            words("naïve Straße Łódź tiếng"),
            ["naïve", "Straße", "Łódź", "tiếng"]
        );
    }

    #[test]
    fn code_is_not_checked() {
        assert_eq!(words("run `cargo tset` now"), ["run", "now"]);
        assert_eq!(words("a ``x ` y`` b"), ["a", "b"]);
        assert_eq!(words("unclosed `tick here"), ["unclosed", "tick", "here"]);
        assert_eq!(
            words("before\n```rust\nlet xyzzy = 1;\n```\nafter"),
            ["before", "after"]
        );
        assert_eq!(words("text\n```\nopen fence"), ["text"]);
    }

    #[test]
    fn links_mentions_and_addresses_are_not_checked() {
        assert_eq!(
            words("see https://exmaple.org/pathh and www.exmaple.org ok"),
            ["see", "and", "ok"]
        );
        assert_eq!(
            words("check HTTPS://EXMAPLE.ORG WWW.Exmaple.org MAILTO:test@exmaple.org über"),
            ["check", "über"]
        );
        assert_eq!(words("hi @alise:matrix.org and @bobb"), ["hi", "and"]);
        assert_eq!(words("mail me at foo@barr.de"), ["mail", "me", "at"]);
        assert_eq!(words("join #diddyy:matrix.org now"), ["join", "now"]);
        assert_eq!(words("a #hashtag"), ["a", "hashtag"]);
    }

    #[test]
    fn commands_and_shortcodes_are_not_checked() {
        assert_eq!(words("/shrug whatevr"), ["whatevr"]);
        assert_eq!(words("!remindme tomorow"), ["tomorow"]);
        assert_eq!(words("wow! nice"), ["wow", "nice"]);
        assert_eq!(words("nice :thumbsupp: :smil"), ["nice"]);
    }

    #[test]
    fn numbers_files_and_identifiers_are_not_checked() {
        assert_eq!(words("v1 2nd 0.1.0 main.rs snake_case done"), ["done"]);
    }

    #[test]
    fn ranges_point_into_the_text() {
        let text = "ab **cd** ü";
        let ranges = checkable(text);
        assert_eq!(ranges, [0..2, 5..7, 10..12]);
    }
}
