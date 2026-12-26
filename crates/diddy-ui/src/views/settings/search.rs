use std::ops::Range;

use super::Page;
use super::search_index::{INDEX, title_shown};
use crate::planned_ui::SHOW_PLANNED_FEATURES;
use crate::profile_editor_model::EditorTab;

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

/// The byte ranges of `text` that `query` matches: the start of each word one
/// of its words begins, to mark them in a result.
pub fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let wanted = words(query);
    if wanted.is_empty() {
        return Vec::new();
    }
    // The words of `text`, each letter folded and with where it ends.
    let mut found: Vec<Vec<(usize, usize, char)>> = vec![Vec::new()];
    for (start, c) in text.char_indices() {
        let folded = fold_accent(c).to_lowercase().next().unwrap_or(c);
        if folded.is_alphanumeric() || folded == '@' || folded == '#' {
            if let Some(word) = found.last_mut() {
                word.push((start, start + c.len_utf8(), folded));
            }
        } else {
            found.push(Vec::new());
        }
    }
    found
        .iter()
        .filter_map(|word| {
            let longest = wanted
                .iter()
                .filter(|want| {
                    let mut letters = word.iter().map(|letter| letter.2);
                    want.chars().all(|c| letters.next() == Some(c))
                })
                .map(|want| want.chars().count())
                .max()?;
            Some(word.first()?.0..word.get(longest.checked_sub(1)?)?.1)
        })
        .collect()
}

/// Whether the page shows up for `query`: by its name, keywords or the title
/// of any of its settings, in English or the language on screen.
pub fn page_matches(page: Page, query: &str) -> bool {
    page_matches_in(page, query, diddy_i18n::text)
}

fn page_matches_in(page: Page, query: &str, shown: impl Fn(&'static str) -> &'static str) -> bool {
    if words(query).is_empty() {
        return true;
    }
    let Some(entry) = INDEX.iter().find(|entry| entry.page == page) else {
        return text_matches(page.name(), query);
    };
    [entry.keywords, shown(entry.keywords)]
        .iter()
        .any(|keywords| text_matches(&format!("{} {keywords}", page.name()), query))
        || entry.titles.iter().any(|title| {
            title_shown(title, SHOW_PLANNED_FEATURES)
                && (text_matches(title, query) || text_matches(shown(title), query))
        })
}

/// Finds the rows of a page as [`page_matches`] finds the page: by the title
/// they show, and by its English in another language.
#[derive(Default)]
pub struct TitleSearch {
    query: String,
    /// The titles found by their English, as they are shown.
    by_english: Vec<&'static str>,
}

impl TitleSearch {
    pub fn new(query: &str, shown: impl Fn(&'static str) -> &'static str) -> Self {
        let query = query.trim().to_owned();
        let titles = INDEX.iter().flat_map(|entry| entry.titles.iter().copied());
        let by_english = titles
            .filter(|_| !query.is_empty())
            .filter(|title| shown(title) != *title && text_matches(title, &query))
            .map(&shown)
            .collect();
        Self { query, by_english }
    }

    /// Whether the row with this title is one to mark. Without a query none is.
    pub fn finds(&self, title: &str) -> bool {
        !self.query.is_empty()
            && (text_matches(title, &self.query) || self.by_english.contains(&title))
    }
}

/// The tab of the profile page that `query` names something on. None if it is
/// the page itself that is looked for: the tab that is open stays.
pub fn profile_tab(query: &str) -> Option<EditorTab> {
    if text_matches(Page::Profile.name(), query) {
        return None;
    }
    EditorTab::with_title(|title| {
        text_matches(title, query) || text_matches(diddy_i18n::text(title), query)
    })
}

/// The page Enter opens among the results `pages`: the one `query` names,
/// else the first.
pub fn best_result(pages: &[Page], query: &str) -> Option<Page> {
    pages
        .iter()
        .find(|page| text_matches(page.name(), query))
        .or(pages.first())
        .copied()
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
                    let shown = diddy_i18n::text(title);
                    shown != page.name()
                        && title_shown(title, SHOW_PLANNED_FEATURES)
                        && (text_matches(title, query) || text_matches(shown, query))
                })
                .take(3)
                .map(diddy_i18n::text)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use diddy_i18n::file::{LocaleFile, Text};

    use super::*;

    #[test]
    fn what_the_profile_page_has_is_found_on_its_tab() {
        assert_eq!(profile_tab("interests"), Some(EditorTab::About));
        assert_eq!(profile_tab("banner"), Some(EditorTab::Card));
        assert_eq!(profile_tab("profile frame"), Some(EditorTab::Avatar));
        assert_eq!(profile_tab("profile"), None);
        assert_eq!(profile_tab(""), None);

        // These two are beside the tabs or above them.
        let everywhere = ["Preview", "Share your profile with others"];
        let entry = INDEX.iter().find(|entry| entry.page == Page::Profile);
        for title in entry.unwrap().titles {
            let found = profile_tab(title).is_some();
            assert_eq!(found, !everywhere.contains(title), "{title}");
        }
    }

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
    fn enter_opens_the_page_the_query_names() {
        let pages = [Page::Appearance, Page::Calls, Page::Devices];
        assert_eq!(best_result(&pages, "devices"), Some(Page::Devices));
        assert_eq!(best_result(&pages, "noise"), Some(Page::Appearance));
        assert_eq!(best_result(&[], "devices"), None);
    }

    #[test]
    fn rows_are_found_by_what_they_show_and_by_their_english() {
        let german = |title| match title {
            "Noise suppression" => "Rauschunterdrückung",
            other => other,
        };
        for query in ["noise", " Rausch "] {
            let search = TitleSearch::new(query, german);
            assert!(search.finds("Rauschunterdrückung"), "{query}");
            assert!(!search.finds("Echo-Unterdrückung"), "{query}");
        }
        assert!(TitleSearch::new("noise", |title| title).finds("Noise suppression"));
        assert!(!TitleSearch::new(" ", german).finds("Rauschunterdrückung"));
        assert!(!TitleSearch::default().finds("Rauschunterdrückung"));
    }

    #[test]
    fn matched_word_starts_are_marked() {
        assert_eq!(match_ranges("Noise suppression", "sup noi"), [0..3, 6..9]);
        // Accents count as one letter and keep their bytes.
        assert_eq!(match_ranges("Über uns", "ub"), vec![0..3; 1]);
        assert_eq!(
            match_ranges("Time format", "ime"),
            Vec::<Range<usize>>::new()
        );
        assert_eq!(match_ranges("Time format", " "), Vec::<Range<usize>>::new());
    }

    #[test]
    fn pages_are_found_by_setting_titles() {
        assert!(page_matches(Page::Calls, "noise suppression"));
        assert!(page_matches(Page::Chat, "time format"));
        assert!(!page_matches(Page::About, "noise suppression"));
        assert!(page_matches(Page::Devices, "recovery"));
        assert!(page_matches(Page::Appearance, ""));
    }

    /// A text in the German that ships with Diddy.
    fn german(text: &'static str) -> &'static str {
        static FILE: LazyLock<LocaleFile> =
            LazyLock::new(|| diddy_i18n::language_file("de").expect("German ships with Diddy"));
        let entry = FILE
            .entries
            .iter()
            .find(|(key, _)| key.context.is_none() && key.text == text);
        match entry {
            Some((_, Text::Single(translated))) => translated,
            _ => text,
        }
    }

    #[test]
    fn pages_are_found_by_words_of_the_language_on_screen() {
        for (page, query) in [
            (Page::Chat, "uhrzeit"),
            (Page::Calls, "kopfhörer"),
            (Page::Calls, "geräusche"),
            (Page::Appearance, "schriftart"),
            (Page::Appearance, "dunkelmodus"),
            (Page::Privacy, "datenschutz"),
            (Page::Notifications, "stummschalten"),
            (Page::Account, "passwort"),
            (Page::Devices, "sitzungen"),
            (Page::Plugins, "erweiterung"),
            (Page::Developer, "arbeitsspeicher"),
            (Page::About, "quellcode"),
        ] {
            assert!(page_matches_in(page, query, german), "{query}");
            assert!(!page_matches_in(page, query, |text| text), "{query}");
        }
        // The English words keep finding them.
        assert!(page_matches_in(Page::Account, "password", german));
        assert!(!page_matches_in(Page::About, "passwort", german));
    }

    #[test]
    fn matching_titles_skip_the_page_name_and_stop_at_three() {
        assert_eq!(matching_titles(Page::Chat, "chat"), Vec::<&str>::new());
        let titles = matching_titles(Page::Chat, "message");
        assert!(titles.len() <= 3);
        assert!(titles.contains(&"Messages"));
    }
}
