//! Words that find an emoji besides its GitHub shortcodes and its English name: the shortcodes
//! the previous client knew, keywords ("happy"), and the names and keywords in the language on
//! screen. `scripts/emoji-words.py` writes the files.

use std::collections::HashMap;
use std::sync::OnceLock;

use emojis::Emoji;

/// Emoji, further shortcodes (space), keywords (`|`).
const ENGLISH: &str = include_str!("words/en.tsv");
/// Emoji, name, keywords (`|`).
const GERMAN: &str = include_str!("words/de.tsv");

/// The further shortcodes and the English keywords of an emoji.
#[derive(Clone, Copy, Default)]
pub struct Further {
    codes: &'static str,
    pub keywords: &'static str,
}

impl Further {
    pub fn codes(&self) -> impl Iterator<Item = &'static str> + use<> {
        self.codes.split_whitespace()
    }
}

/// What an emoji is called in a language other than English.
pub struct Local {
    pub name: &'static str,
    /// In lowercase, as `keywords`.
    lower_name: String,
    keywords: &'static str,
}

/// How a word finds an emoji in the language on screen, the best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LocalMatch {
    /// The name, or one of its so many words.
    Name {
        words: usize,
    },
    Keyword,
    Prefix,
    Inside,
}

impl Local {
    pub fn find(&self, query: &str) -> Option<LocalMatch> {
        let mut words = words(&self.lower_name);
        if self.lower_name == query || words.any(|word| word == query) {
            return Some(LocalMatch::Name {
                words: self.lower_name.split_whitespace().count(),
            });
        }
        if self.keywords.split('|').any(|keyword| keyword == query) {
            return Some(LocalMatch::Keyword);
        }
        if starts_a_word(&self.lower_name, query) || starts_a_word(self.keywords, query) {
            return Some(LocalMatch::Prefix);
        }
        self.lower_name
            .contains(query)
            .then_some(LocalMatch::Inside)
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
}

/// Whether a word of `text` starts with `query`.
pub fn starts_a_word(text: &str, query: &str) -> bool {
    words(text).any(|word| word.starts_with(query))
}

/// An emoji with or without the selector that asks for its colour picture.
fn plain(emoji: &str) -> String {
    emoji.replace('\u{fe0f}', "")
}

/// The lines of a file by their emoji, split at the tabs.
fn rows(file: &'static str) -> HashMap<String, (&'static str, &'static str)> {
    file.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let emoji = plain(fields.next()?);
            Some((emoji, (fields.next()?, fields.next()?)))
        })
        .collect()
}

/// [`Further`] of every emoji, in the order of [`emojis::iter`].
pub fn further() -> impl Iterator<Item = Further> {
    let rows = rows(ENGLISH);
    emojis::iter().map(move |emoji| {
        rows.get(&plain(emoji.as_str()))
            .map_or_else(Further::default, |&(codes, keywords)| Further {
                codes,
                keywords,
            })
    })
}

/// [`Local`] of every emoji in `language`, in the order of [`emojis::iter`]; `None` for a
/// language without a file.
pub fn local(language: &str) -> Option<&'static [Option<Local>]> {
    static LOCAL: OnceLock<Vec<Option<Local>>> = OnceLock::new();
    if diddy_i18n::plural::base_language(language) != "de" {
        return None;
    }
    Some(LOCAL.get_or_init(|| {
        let rows = rows(GERMAN);
        emojis::iter()
            .map(|emoji| {
                let &(name, keywords) = rows.get(&plain(emoji.as_str()))?;
                Some(Local {
                    name,
                    lower_name: name.to_lowercase(),
                    keywords,
                })
            })
            .collect()
    }))
}

/// The emoji of a shortcode, also of one the previous client knew.
pub fn by_shortcode(code: &str) -> Option<&'static Emoji> {
    static FURTHER: OnceLock<HashMap<&'static str, &'static Emoji>> = OnceLock::new();
    emojis::get_by_shortcode(code).or_else(|| {
        FURTHER
            .get_or_init(|| {
                emojis::iter()
                    .zip(further())
                    .flat_map(|(emoji, further)| further.codes().map(move |code| (code, emoji)))
                    .collect()
            })
            .get(code)
            .copied()
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn nearly_every_emoji_has_words() {
        let all = emojis::iter().count();
        let english = further()
            .filter(|further| !further.keywords.is_empty())
            .count();
        let german = local("de").unwrap().iter().flatten().count();
        assert!(english * 100 >= all * 98, "{english} of {all}");
        assert!(german * 100 >= all * 98, "{german} of {all}");
        assert!(local("en").is_none());
        assert!(local("de-AT").is_some());
    }

    #[test]
    fn a_further_shortcode_names_one_emoji_and_takes_none_away() {
        let mut seen = HashSet::new();
        for code in further().flat_map(|further| further.codes()) {
            assert!(super::super::valid_shortcode(code), "{code}");
            assert!(emojis::get_by_shortcode(code).is_none(), "{code}");
            assert!(seen.insert(code), "{code}");
        }
    }

    #[test]
    fn shortcodes_of_the_previous_client_are_known() {
        for (code, emoji) in [
            ("slight_smile", "🙂"),
            ("thumbs_up", "👍"),
            ("flag_de", "🇩🇪"),
            ("cat", "🐱"),
        ] {
            assert_eq!(by_shortcode(code).map(Emoji::as_str), Some(emoji), "{code}");
        }
        assert!(by_shortcode("no").is_none());
    }

    #[test]
    fn whole_words_match_better_than_parts() {
        let heart = Local {
            name: "rotes Herz",
            lower_name: "rotes herz".into(),
            keywords: "liebe|in ordnung",
        };
        assert_eq!(heart.find("herz"), Some(LocalMatch::Name { words: 2 }));
        assert_eq!(
            heart.find("rotes herz"),
            Some(LocalMatch::Name { words: 2 })
        );
        assert_eq!(heart.find("in ordnung"), Some(LocalMatch::Keyword));
        assert_eq!(heart.find("ordn"), Some(LocalMatch::Prefix));
        assert_eq!(heart.find("tes"), Some(LocalMatch::Inside));
        assert_eq!(heart.find("hund"), None);
    }
}
