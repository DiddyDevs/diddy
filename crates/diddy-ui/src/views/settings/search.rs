use std::ops::Range;

use super::Page;
use super::search_index::INDEX;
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

/// Whether `c` belongs to a script that puts no spaces between words. Hangul does.
fn without_spaces(c: char) -> bool {
    matches!(
        c,
        // Thai and Lao, Burmese, Khmer.
        '\u{0E00}'..='\u{0EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}'
        // The Han repeat mark, Hiragana and Katakana with their extensions.
        | '\u{3005}' | '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}'
        // Han.
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        | '\u{20000}'..='\u{3FFFF}'
    )
}

/// Whether `want` of a query finds `word` of a text. It has to start it, except
/// in a script without spaces, where a whole phrase is one word.
fn finds(word: &str, want: &str) -> bool {
    if want.chars().any(without_spaces) {
        word.contains(want)
    } else {
        word.starts_with(want)
    }
}

/// Whether [`finds`] holds for every word of `query` and some word of `text`.
pub fn text_matches(text: &str, query: &str) -> bool {
    let wanted = words(query);
    if wanted.is_empty() {
        return true;
    }
    let have = words(text);
    wanted
        .iter()
        .all(|want| have.iter().any(|word| finds(word, want)))
}

/// The bytes of `word`, given as its letters and where each is, that `want`
/// marks: where [`finds`] finds it first.
fn marked(word: &[(usize, usize, char)], want: &str) -> Option<Range<usize>> {
    let length = want.chars().count();
    let is_want =
        |letters: &[(usize, usize, char)]| letters.iter().map(|letter| letter.2).eq(want.chars());
    let letters = if want.chars().any(without_spaces) {
        word.windows(length).find(|letters| is_want(letters))
    } else {
        word.get(..length).filter(|letters| is_want(letters))
    }?;
    Some(letters.first()?.0..letters.last()?.1)
}

/// The byte ranges of `text` that `query` matches, in order and apart from each
/// other, to mark them in a result.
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
    let mut ranges: Vec<_> = found
        .iter()
        .flat_map(|word| wanted.iter().filter_map(move |want| marked(word, want)))
        .collect();
    ranges.sort_by_key(|range| (range.start, range.end));
    // Two words of the query may mark the same letters.
    ranges.dedup_by(|next, last| {
        let overlaps = next.start < last.end;
        if overlaps {
            last.end = last.end.max(next.end);
        }
        overlaps
    });
    ranges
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
        || entry
            .titles
            .iter()
            .any(|title| text_matches(title, query) || text_matches(shown(title), query))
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
    fn writing_without_spaces_is_found_inside_a_word() {
        assert!(text_matches("噪声抑制", "抑制"));
        assert_eq!(match_ranges("噪声抑制", "抑制"), vec![6..12; 1]);
        assert_eq!(match_ranges("噪声抑制", "抑制 噪声"), [0..6, 6..12]);
        // What two words of the query share is marked once.
        assert_eq!(match_ranges("噪声抑制", "声抑 抑制"), vec![3..12; 1]);
        assert!(text_matches("GIF动画", "gif 动画"));
        assert!(!text_matches("GIF动画", "if"));
        // Korean puts spaces between words.
        assert!(!text_matches("알림소리", "소리"));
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
        static FILE: LazyLock<LocaleFile> = LazyLock::new(|| language_file("de"));
        translated(&FILE, text)
    }

    /// A text in the Chinese that ships with Diddy.
    fn chinese(text: &'static str) -> &'static str {
        static FILE: LazyLock<LocaleFile> = LazyLock::new(|| language_file("zh-Hans"));
        translated(&FILE, text)
    }

    fn language_file(code: &str) -> LocaleFile {
        diddy_i18n::language_file(code).expect("the language ships with Diddy")
    }

    fn translated(file: &'static LocaleFile, text: &'static str) -> &'static str {
        let entry = file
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
    fn spell_checking_is_found() {
        assert!(page_matches_in(Page::Chat, "spell", |text| text));
        assert!(page_matches_in(Page::Chat, "rechtschreibung", german));
        assert!(page_matches_in(Page::Chat, "rechtschreibprüf", german));
        assert!(page_matches_in(Page::Chat, "拼写", chinese));
    }

    #[test]
    fn chinese_is_found_inside_a_title() {
        for (page, query) in [(Page::Calls, "抑制"), (Page::Appearance, "大小")] {
            assert!(page_matches_in(page, query, chinese), "{query}");
        }
        assert!(TitleSearch::new("大小", chinese).finds("文字大小"));
    }

    #[test]
    fn the_shortcuts_are_found_by_what_they_do() {
        assert!(page_matches(Page::Shortcuts, "next unread room"));
        assert!(page_matches(Page::Shortcuts, "zoom"));
        assert!(page_matches_in(Page::Shortcuts, "tastenkürzel", german));
    }

    #[test]
    fn matching_titles_skip_the_page_name_and_stop_at_three() {
        assert_eq!(matching_titles(Page::Chat, "chat"), Vec::<&str>::new());
        let titles = matching_titles(Page::Chat, "message");
        assert!(titles.len() <= 3);
        assert!(titles.contains(&"Messages"));
    }
}
