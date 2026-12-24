//! Short texts that other people choose: names, topics and previews.

use std::borrow::Cow;

/// Whether `c` changes the text around it without being seen itself. The same
/// list as `diddy_core::visible_text`, which does not build for the browser.
fn is_hidden_format(c: char) -> bool {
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
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// `text` without hidden format characters, so a name cannot pose as another
/// or turn the rest of a row around.
pub fn clean(text: &str) -> Cow<'_, str> {
    if text.chars().any(is_hidden_format) {
        Cow::Owned(text.chars().filter(|c| !is_hidden_format(*c)).collect())
    } else {
        Cow::Borrowed(text)
    }
}

/// The local part of a user or room id, for when there is no name.
pub fn local_part(id: &str) -> &str {
    let id = id.strip_prefix(['@', '!', '#']).unwrap_or(id);
    id.split(':').next().unwrap_or(id)
}

/// What a person is called: their display name, or the local part of their id
/// when they have none (or one that cannot be seen).
pub fn user_name(display_name: Option<&str>, user_id: &str) -> String {
    display_name
        .map(clean)
        .filter(|name| !name.trim().is_empty())
        .map_or_else(|| local_part(user_id).to_owned(), Cow::into_owned)
}

/// Most characters a one-line preview keeps.
const LINE_CHARS: usize = 120;

/// `text` on one line and not longer than a row can show.
pub fn one_line(text: &str) -> String {
    let mut line = String::new();
    let mut count = 0;
    for word in clean(text).split_whitespace() {
        if count > 0 {
            line.push(' ');
            count += 1;
        }
        for c in word.chars() {
            if count >= LINE_CHARS {
                return line;
            }
            line.push(c);
            count += 1;
        }
    }
    line
}

/// The first letter of `name`, and that of its last word when there is room
/// for `two`, as Diddy's avatars do.
pub fn initials(name: &str, two: bool) -> String {
    let (name, is_id) = match name.strip_prefix(['@', '#', '!', '+']) {
        Some(id) => (id.split(':').next().unwrap_or(id), true),
        None => (name, false),
    };
    let first_of = |text: &str| text.chars().find(|c| c.is_alphanumeric());
    let mut words = name.split_whitespace().filter_map(first_of);
    let first = words.next().unwrap_or('?');
    let last = words.next_back().filter(|_| two && !is_id);
    first
        .to_uppercase()
        .chain(last.into_iter().flat_map(char::to_uppercase))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_characters_do_not_reach_the_screen() {
        assert_eq!(clean("Alice\u{202E}gnp.exe"), "Alicegnp.exe");
        assert!(matches!(clean("Dora"), Cow::Borrowed("Dora")));
        // Emoji sequences need the joiner.
        let family = "\u{1F468}\u{200D}\u{1F469}";
        assert_eq!(clean(family), family);
    }

    #[test]
    fn a_name_that_cannot_be_seen_falls_back_to_the_id() {
        assert_eq!(user_name(Some("Ava"), "@a:x.org"), "Ava");
        assert_eq!(user_name(None, "@alice:example.org"), "alice");
        assert_eq!(user_name(Some("\u{3164}\u{200B}"), "@bob:x"), "bob");
        assert_eq!(user_name(Some("  "), "@bob:x"), "bob");
    }

    #[test]
    fn previews_are_one_short_line() {
        assert_eq!(one_line("a\n\n  b\tc"), "a b c");
        assert_eq!(one_line(&"x".repeat(500)).chars().count(), LINE_CHARS);
    }

    #[test]
    fn initials_are_upper_case_and_skip_sigils() {
        assert_eq!(initials("Rust Matrix", false), "R");
        assert_eq!(initials("@alice:example.org", true), "A");
        assert_eq!(initials("Ava Laurent", true), "AL");
        assert_eq!(initials("🎂 party", false), "P");
        assert_eq!(initials("", true), "?");
    }
}
