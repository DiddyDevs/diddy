use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

#[cfg(not(target_family = "wasm"))]
use sha2::{Digest as _, Sha256};

pub mod personal;
pub mod words;

pub const MAX_SUGGESTIONS: usize = 5;

/// A dictionary the composer checks with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    English,
    German,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::German];

    /// The language a locale such as `de-DE`, `de_AT.UTF-8` or `en` names.
    pub fn from_locale(locale: &str) -> Option<Self> {
        let code = locale
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match code.as_str() {
            "en" => Some(Self::English),
            "de" => Some(Self::German),
            _ => None,
        }
    }
}

/// The dictionaries to load for `locale` (the interface language, or the
/// system's): its own language first, then English, which chats mix in
/// whatever the locale.
pub fn languages_for(locale: Option<&str>) -> Vec<Language> {
    let mut languages = Vec::new();
    if let Some(language) = locale.and_then(Language::from_locale) {
        languages.push(language);
    }
    if !languages.contains(&Language::English) {
        languages.push(Language::English);
    }
    languages
}

/// The system's locale, e.g. `de-DE`.
pub fn system_locale() -> Option<String> {
    sys_locale::get_locale()
}

/// The commit the German dictionary first appears in. Its files stay there unchanged;
/// a new dictionary is a new commit with a new SHA-256 here.
#[cfg(not(target_family = "wasm"))]
const GERMAN_COMMIT: &str = "1f24b9f994c41d550d47980d5be51bb4af891480";
#[cfg(not(target_family = "wasm"))]
const GERMAN_AFF_SHA256: &str = "57fdd1b16aac2131003c91e0cf2a488becb970382a402a9ce089307301cb3ef0";
#[cfg(not(target_family = "wasm"))]
const GERMAN_DIC_SHA256: &str = "b5c781a0cf6f285fb6b9b8ab02fbea104b987104a1efdda8a835837e89e3ec77";

#[cfg(not(target_family = "wasm"))]
fn german_url(name: &str) -> String {
    format!(
        "https://raw.githubusercontent.com/DiddyDevs/diddy/{GERMAN_COMMIT}/dictionaries/de/{name}"
    )
}

#[cfg(not(target_family = "wasm"))]
fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(not(target_family = "wasm"))]
fn verify_text(bytes: Vec<u8>, expected: &str) -> Result<String, String> {
    let got = sha256_hex(&bytes);
    if got != expected {
        return Err(format!("checksum mismatch: expected {expected}, got {got}"));
    }
    String::from_utf8(bytes).map_err(|err| format!("not UTF-8 text: {err}"))
}

#[cfg(not(target_family = "wasm"))]
fn fetch_german() -> Result<(String, String), String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("Diddy/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|err| format!("downloading the German dictionary: {err}"))?;
    let fetch = |name: &str, digest: &str| -> Result<String, String> {
        let response = client
            .get(german_url(name))
            .send()
            .map_err(|err| format!("downloading {name}: {err}"))?;
        let bytes = response
            .error_for_status()
            .map_err(|err| format!("downloading {name}: {err}"))?
            .bytes()
            .map_err(|err| format!("reading {name}: {err}"))?;
        verify_text(bytes.to_vec(), digest).map_err(|err| format!("{name}: {err}"))
    };
    Ok((
        fetch("de_DE.aff", GERMAN_AFF_SHA256)?,
        fetch("de_DE.dic", GERMAN_DIC_SHA256)?,
    ))
}

#[cfg(target_family = "wasm")]
fn fetch_german() -> Result<(String, String), String> {
    Err("loading the German dictionary is unavailable in the browser".to_owned())
}

/// The loaded dictionaries. Loading parses a few megabytes, so do it once and
/// off the UI thread.
pub struct Speller {
    dictionaries: Vec<spellbook::Dictionary>,
}

impl Speller {
    /// Loads the dictionaries for `languages`. English is part of the app; the German
    /// files are fetched from GitHub at a pinned commit and checked against their SHA-256.
    /// A failure leaves the whole check off, so German text is not underlined with English
    /// rules.
    pub fn load(languages: &[Language]) -> Result<Self, String> {
        let german = if languages.contains(&Language::German) {
            Some(fetch_german()?)
        } else {
            None
        };
        Self::load_with(languages, german)
    }

    fn load_with(languages: &[Language], german: Option<(String, String)>) -> Result<Self, String> {
        let mut dictionaries = Vec::with_capacity(languages.len());
        for language in languages {
            dictionaries.push(match language {
                Language::English => spellbook::Dictionary::new(
                    include_str!("../dictionaries/en_US.aff"),
                    include_str!("../dictionaries/en_US.dic"),
                )
                .map_err(|err| format!("loading the {language:?} dictionary: {err}"))?,
                Language::German => {
                    let (aff, dic) = german.as_ref().ok_or_else(|| {
                        "loading the German dictionary: the files are not available".to_owned()
                    })?;
                    spellbook::Dictionary::new(aff, dic)
                        .map_err(|err| format!("loading the {language:?} dictionary: {err}"))?
                }
            });
        }
        Ok(Self { dictionaries })
    }

    /// Whether `word` is spelled right in any dictionary or is in `own`, the
    /// user's word list.
    pub fn is_correct(&self, word: &str, own: &BTreeSet<String>) -> bool {
        let known = |word: &str| {
            personal::contains(own, word) || self.dictionaries.iter().any(|dict| dict.check(word))
        };
        known(word) || clitic_stem(word).is_some_and(known)
    }

    pub fn misspelled(
        &self,
        text: &str,
        cursor: Option<usize>,
        own: &BTreeSet<String>,
    ) -> Vec<Range<usize>> {
        self.misspelled_with(text, cursor, own, &mut WordMemo::default())
    }

    /// [`Self::misspelled`], asking the dictionaries only about words `memo`
    /// has no answer for yet. A composer checks its whole text again after
    /// every keystroke; with the memo of the last check that costs one lookup
    /// for the word that changed instead of one per word of the text.
    pub fn misspelled_with(
        &self,
        text: &str,
        cursor: Option<usize>,
        own: &BTreeSet<String>,
        memo: &mut WordMemo,
    ) -> Vec<Range<usize>> {
        let checkable = words::checkable(text);
        let misspelled = checkable
            .iter()
            .filter(|range| Some(range.end) != cursor)
            .filter(|range| !memo.check(&text[(*range).clone()], |word| self.is_correct(word, own)))
            .cloned()
            .collect();
        memo.trim(text, &checkable);
        misspelled
    }

    /// Up to [`MAX_SUGGESTIONS`] replacements for `word`: the dictionaries'
    /// suggestions taken in turns, the first dictionary first.
    pub fn suggestions(&self, word: &str) -> Vec<String> {
        let lists = self
            .dictionaries
            .iter()
            .map(|dict| {
                let mut list = Vec::new();
                dict.suggest(word, &mut list);
                list
            })
            .collect::<Vec<_>>();
        interleave(lists, MAX_SUGGESTIONS)
    }
}

/// Most words a [`WordMemo`] keeps besides those of the text on screen; see
/// [`WordMemo::trim`].
const MEMO_WORDS: usize = 4096;

/// Which words were spelled right, as far as they have been checked. Only
/// valid for one [`Speller`] and one word list of the user's: start a new one
/// when either changes.
#[derive(Debug, Default)]
pub struct WordMemo {
    correct: HashMap<Arc<str>, bool>,
    order: VecDeque<Arc<str>>,
    lookups: usize,
}

impl WordMemo {
    /// Whether `word` already has a cached answer.
    pub fn contains(&self, word: &str) -> bool {
        self.correct.contains_key(word)
    }

    /// The cached answer for `word`, if checked before.
    pub fn get(&self, word: &str) -> Option<bool> {
        self.correct.get(word).copied()
    }

    /// Stores `correct` for `word`.
    pub fn insert(&mut self, word: &str, correct: bool) {
        if let Some(slot) = self.correct.get_mut(word) {
            *slot = correct;
            return;
        }
        let key: Arc<str> = Arc::from(word);
        self.order.push_back(key.clone());
        self.correct.insert(key, correct);
    }

    /// Forgets the oldest words past [`MEMO_WORDS`], but none of `text`'s
    /// `words`: a text with more words than that would otherwise push out its
    /// own answers and be checked again without end.
    pub fn trim(&mut self, text: &str, words: &[Range<usize>]) {
        let mut excess = self.correct.len().saturating_sub(MEMO_WORDS);
        if excess == 0 {
            return;
        }
        let used: HashSet<&str> = words.iter().map(|range| &text[range.clone()]).collect();
        let correct = &mut self.correct;
        self.order.retain(|word| {
            if excess == 0 || used.contains(&**word) {
                return true;
            }
            excess -= 1;
            correct.remove(word);
            false
        });
    }

    /// Whether `word` is correct, from the memo or else from `check`, whose
    /// answer is kept.
    pub fn check(&mut self, word: &str, check: impl FnOnce(&str) -> bool) -> bool {
        if let Some(&correct) = self.correct.get(word) {
            return correct;
        }
        self.lookups += 1;
        let correct = check(word);
        self.insert(word, correct);
        correct
    }

    /// How many words were not in the memo and had to be checked.
    pub fn lookups(&self) -> usize {
        self.lookups
    }
}

/// The lists' entries taken in turns (first of each, then second of each, …),
/// without repeats, at most `max`.
fn interleave(lists: Vec<Vec<String>>, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for index in 0..longest {
        for list in &lists {
            if out.len() == max {
                return out;
            }
            if let Some(entry) = list.get(index)
                && !out.contains(entry)
            {
                out.push(entry.clone());
            }
        }
    }
    out.truncate(max);
    out
}

/// `geht` for `geht's`, `Gabi` for `Gabi’s`: German contractions and
/// possessives the dictionaries do not list themselves.
fn clitic_stem(word: &str) -> Option<&str> {
    let (stem, suffix) = word.rsplit_once(['\'', '\u{2019}'])?;
    (suffix == "s" && !stem.is_empty()).then_some(stem)
}

/// The misspelled word at `offset` (a click inside it or right at its end),
/// among `misspelled` ranges.
pub fn word_at(misspelled: &[Range<usize>], offset: usize) -> Option<Range<usize>> {
    misspelled
        .iter()
        .find(|range| range.start <= offset && offset <= range.end)
        .cloned()
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use super::*;

    fn speller() -> &'static Speller {
        static SPELLER: OnceLock<Speller> = OnceLock::new();
        SPELLER.get_or_init(|| {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let german = (
                std::fs::read_to_string(root.join("dictionaries/de/de_DE.aff")).expect("de_DE.aff"),
                std::fs::read_to_string(root.join("dictionaries/de/de_DE.dic")).expect("de_DE.dic"),
            );
            Speller::load_with(&[Language::German, Language::English], Some(german))
                .expect("dictionaries load")
        })
    }

    fn misspelled(text: &str, cursor: Option<usize>) -> Vec<&str> {
        speller()
            .misspelled(text, cursor, &BTreeSet::new())
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn the_memo_checks_each_word_once() {
        let mut memo = WordMemo::default();
        let mut asked = Vec::new();
        let mut check = |memo: &mut WordMemo, word: &str| {
            memo.check(word, |word| {
                asked.push(word.to_owned());
                word != "helo"
            })
        };
        assert!(check(&mut memo, "hello"));
        assert!(!check(&mut memo, "helo"));
        assert!(check(&mut memo, "hello"));
        assert!(!check(&mut memo, "helo"));
        assert_eq!(asked, ["hello", "helo"]);
        assert_eq!(memo.lookups(), 2);
    }

    #[test]
    fn the_memo_evicts_the_oldest_entries_when_full() {
        let mut memo = WordMemo::default();
        for index in 0..MEMO_WORDS {
            memo.check(&format!("w{index}"), |_| true);
        }
        assert_eq!(memo.correct.len(), MEMO_WORDS);
        memo.check("one more", |_| false);
        memo.trim("", &[]);
        assert_eq!(memo.correct.len(), MEMO_WORDS);
        assert_eq!(memo.order.len(), MEMO_WORDS);
        // The oldest word was evicted, recent ones stayed cached.
        assert!(!memo.contains("w0"));
        assert!(memo.contains(&format!("w{}", MEMO_WORDS - 1)));
        assert!(!memo.check("one more", |_| true));
    }

    #[test]
    fn the_memo_keeps_every_word_of_a_long_text() {
        let mut memo = WordMemo::default();
        memo.insert("earlier", true);
        let mut text = String::new();
        let mut words = Vec::new();
        for index in 0..MEMO_WORDS + 500 {
            let start = text.len();
            text.push_str(&format!("w{index}"));
            words.push(start..text.len());
            text.push(' ');
        }
        for range in &words {
            memo.insert(&text[range.clone()], true);
        }
        memo.trim(&text, &words);
        assert!(
            words
                .iter()
                .all(|range| memo.contains(&text[range.clone()]))
        );
        assert!(!memo.contains("earlier"));
        // Once the text is gone, so are the words past the limit.
        memo.trim("", &[]);
        assert_eq!(memo.correct.len(), MEMO_WORDS);
    }

    #[test]
    fn typing_one_more_word_checks_only_that_word() {
        let text = "Hallo, wie geht's? Ich hab das Strassenbahn-Tikcet, helo. \
                    Hello, how are you? Die Straßenbahn kommt gleich.";
        let own = BTreeSet::new();
        let mut memo = WordMemo::default();
        let first = speller().misspelled_with(text, None, &own, &mut memo);
        // The same answer as without a memo.
        assert_eq!(first, speller().misspelled(text, None, &own));
        let words = memo.lookups();
        assert!(words > 10, "{words} distinct words");

        // The next keystroke: the text again with one more word. Without the
        // memo every word of the text goes to the dictionaries again.
        let typed = format!("{text} Tschüss");
        let second = speller().misspelled_with(&typed, None, &own, &mut memo);
        assert_eq!(second, speller().misspelled(&typed, None, &own));
        assert_eq!(memo.lookups(), words + 1);

        // Moving the cursor asks nothing new either.
        speller().misspelled_with(&typed, Some(5), &own, &mut memo);
        assert_eq!(memo.lookups(), words + 1);
    }

    #[test]
    fn locales_pick_their_language_and_english() {
        assert_eq!(
            languages_for(Some("de-DE")),
            [Language::German, Language::English]
        );
        assert_eq!(
            languages_for(Some("de_AT.UTF-8")),
            [Language::German, Language::English]
        );
        assert_eq!(languages_for(Some("en-GB")), [Language::English]);
        assert_eq!(languages_for(Some("fr-FR")), [Language::English]);
        assert_eq!(languages_for(None), [Language::English]);
    }

    #[test]
    fn both_languages_are_accepted() {
        assert!(misspelled("Hallo, wie geht's? Hello, how are you?", None).is_empty());
        assert!(misspelled("Die Straßenbahn kommt gleich, don't worry.", None).is_empty());
        assert_eq!(
            misspelled("Ich hab das Strassenbahn-Tikcet, helo", None),
            ["Strassenbahn", "Tikcet", "helo"]
        );
    }

    #[test]
    fn contractions_with_s_check_their_stem() {
        assert_eq!(clitic_stem("geht's"), Some("geht"));
        assert_eq!(clitic_stem("Gabi\u{2019}s"), Some("Gabi"));
        assert_eq!(clitic_stem("don't"), None);
        assert_eq!(clitic_stem("'s"), None);
        assert!(misspelled("wie geht's, gibt\u{2019}s Neues?", None).is_empty());
        assert_eq!(misspelled("wie gehtt's", None), ["gehtt's"]);
    }

    #[test]
    fn the_word_being_typed_is_left_alone() {
        let text = "wie gehtt";
        assert!(misspelled(text, Some(text.len())).is_empty());
        assert_eq!(misspelled(text, Some(3)), ["gehtt"]);
        assert_eq!(misspelled(text, None), ["gehtt"]);
    }

    #[test]
    fn own_words_count_as_correct() {
        let mut own = BTreeSet::new();
        personal::add(&mut own, "Diddy");
        assert!(speller().is_correct("Diddy", &own));
        assert!(!speller().is_correct("Diddyy", &own));
    }

    #[test]
    fn suggestions_are_capped_and_include_the_fix() {
        let suggestions = speller().suggestions("Strassenbahn");
        assert!(suggestions.len() <= MAX_SUGGESTIONS);
        assert_eq!(suggestions.first().map(String::as_str), Some("Straßenbahn"));
        assert!(speller().suggestions("helo").iter().any(|s| s == "hello"));
    }

    #[test]
    fn interleaving_takes_turns_and_drops_repeats() {
        let lists = vec![
            vec!["a".to_string(), "b".into(), "c".into()],
            vec!["a".to_string(), "x".into()],
        ];
        assert_eq!(interleave(lists.clone(), 5), ["a", "b", "x", "c"]);
        assert_eq!(interleave(lists, 2), ["a", "b"]);
        assert!(interleave(Vec::new(), 5).is_empty());
    }

    #[test]
    fn word_at_finds_the_clicked_word() {
        let ranges = [2..6, 10..14];
        assert_eq!(word_at(&ranges, 2), Some(2..6));
        assert_eq!(word_at(&ranges, 6), Some(2..6));
        assert_eq!(word_at(&ranges, 12), Some(10..14));
        assert_eq!(word_at(&ranges, 8), None);
    }

    #[test]
    fn a_missing_german_dictionary_leaves_no_spelling() {
        assert!(Speller::load_with(&[Language::German], None).is_err());
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    #[ignore = "downloads the German dictionary from GitHub"]
    fn downloads_the_german_dictionary() {
        let (aff, dic) = fetch_german().expect("download");
        assert_eq!(sha256_hex(aff.as_bytes()), GERMAN_AFF_SHA256);
        assert_eq!(sha256_hex(dic.as_bytes()), GERMAN_DIC_SHA256);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn the_remote_checksum_matches_the_committed_files() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let aff = std::fs::read(root.join("dictionaries/de/de_DE.aff")).expect("de_DE.aff");
        let dic = std::fs::read(root.join("dictionaries/de/de_DE.dic")).expect("de_DE.dic");
        assert_eq!(sha256_hex(&aff), GERMAN_AFF_SHA256);
        assert_eq!(sha256_hex(&dic), GERMAN_DIC_SHA256);
        assert!(verify_text(aff, GERMAN_AFF_SHA256).is_ok());
        assert!(verify_text(dic, GERMAN_DIC_SHA256).is_ok());
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn a_wrong_checksum_is_rejected() {
        assert!(verify_text(b"not a dictionary".to_vec(), GERMAN_AFF_SHA256).is_err());
    }
}
