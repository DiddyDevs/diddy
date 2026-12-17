//! The settings search: every word of the query has to start a word of the
//! page's name, keywords or one of its setting titles ("noise sup" finds
//! "Noise suppression"), as in the previous client.

use super::Page;
use super::search_index::{INDEX, page_shown, title_shown};
use crate::planned_ui::SHOW_PLANNED_FEATURES;

/// Lower-cases, strips accents and splits into words made of letters, digits,
/// `@` and `#`.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        let c = fold_accent(c);
        for lower in c.to_lowercase() {
            if lower.is_alphanumeric() || lower == '@' || lower == '#' {
                current.push(lower);
            } else if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// The common Latin accents, so "ubersicht" finds "Übersicht".
fn fold_accent(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'A',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'È' | 'É' | 'Ê' | 'Ë' => 'E',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' => 'O',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    }
}

/// Whether every word of `query` starts a word of `text`.
pub fn text_matches(text: &str, query: &str) -> bool {
    let wanted = words(query);
    if wanted.is_empty() {
        return true;
    }
    let have = words(text);
    wanted
        .iter()
        .all(|want| have.iter().any(|word| word.starts_with(want.as_str())))
}

/// Whether the page shows up for `query`: by its name, keywords or the title
/// of any of its settings.
pub fn page_matches(page: Page, query: &str) -> bool {
    if !page_shown(page, SHOW_PLANNED_FEATURES) {
        return false;
    }
    if words(query).is_empty() {
        return true;
    }
    let Some(entry) = INDEX.iter().find(|entry| entry.page == page) else {
        return text_matches(page.name(), query);
    };
    text_matches(&format!("{} {}", page.name(), entry.keywords), query)
        || entry
            .titles
            .iter()
            .any(|title| title_shown(title, SHOW_PLANNED_FEATURES) && text_matches(title, query))
}

/// The settings of the page that match, shown under its name (at most three).
pub fn matching_titles(page: Page, query: &str) -> Vec<&'static str> {
    if words(query).is_empty() {
        return Vec::new();
    }
    INDEX
        .iter()
        .find(|entry| entry.page == page)
        .map(|entry| {
            entry
                .titles
                .iter()
                .copied()
                .filter(|title| {
                    *title != page.name()
                        && title_shown(title, SHOW_PLANNED_FEATURES)
                        && text_matches(title, query)
                })
                .take(3)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_start_words() {
        assert!(text_matches("Noise suppression", "noise sup"));
        assert!(text_matches("Noise suppression", "SUPP noise"));
        assert!(!text_matches("Noise suppression", "pression"));
        assert!(text_matches("anything", "   "));
    }

    #[test]
    fn accents_and_punctuation_are_ignored() {
        assert!(text_matches("Übersicht", "ubersicht"));
        assert!(text_matches("Media & Previews", "media previews"));
        assert!(text_matches("Contains @room", "@ro"));
    }

    #[test]
    fn pages_are_found_by_setting_titles() {
        assert!(page_matches(Page::Calls, "noise suppression"));
        assert!(page_matches(Page::Chat, "time format"));
        assert!(!page_matches(Page::About, "noise suppression"));
        assert!(page_matches(Page::Devices, "recovery"));
        assert!(page_matches(Page::Appearance, ""));
    }

    #[test]
    fn matching_titles_skip_the_page_name_and_stop_at_three() {
        assert_eq!(matching_titles(Page::Chat, "chat"), Vec::<&str>::new());
        let titles = matching_titles(Page::Chat, "message");
        assert!(titles.len() <= 3);
        assert!(titles.contains(&"Messages"));
    }
}
