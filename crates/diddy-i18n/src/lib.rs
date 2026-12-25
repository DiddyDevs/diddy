//! Diddy's interface languages (#82).
//!
//! A text is looked up by its English wording, so the code reads as before:
//!
//! ```
//! use diddy_i18n::{t, tc, tn};
//!
//! let title: &'static str = t!("Language");
//! let greeting: String = t!("Hello {{name}}", name = "Ann");
//! let open: &'static str = tc!("verb", "Open");
//! let members: String = tn!("{{count}} member", "{{count}} members", 3);
//! assert_eq!(members, "3 members");
//! ```
//!
//! `cargo xtask i18n` collects every text these macros name into
//! `locales/en.json`, the template translators start from; a test fails while
//! that file is out of date. A text kept in a constant is marked with
//! [`t_mark!`] and translated where it is shown, with [`text`].
//!
//! Which language is shown: [`select`] with the `language` setting. Texts
//! come from that language's file, then from its base language (`pt` for
//! `pt-BR`), then English. Language files are those in `locales/` (`BUNDLED`)
//! and the ones loaded in Settings → Appearance ([`add_language`]).

pub mod catalog;
pub mod file;
mod json;
pub mod plural;

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError, RwLock};

pub use catalog::{Catalog, ENGLISH, SYSTEM, normalize_locale, resolve};
pub use file::{LocaleFile, Meta, Problem, fill};

/// The English source: every text of the interface, `locales/en.json`.
const SOURCE_JSON: &str = include_str!("../locales/en.json");

/// The translations that ship with Diddy, `locales/<code>.json` by code. A new
/// one is added here and to the test below. The codes are named so that the
/// language can be picked at start without reading any of the files.
static BUNDLED: [Bundled; 1] = [Bundled::new("de", include_str!("../locales/de.json"))];

struct Bundled {
    code: &'static str,
    json: &'static str,
    file: OnceLock<Option<LocaleFile>>,
}

impl Bundled {
    const fn new(code: &'static str, json: &'static str) -> Self {
        Self {
            code,
            json,
            file: OnceLock::new(),
        }
    }

    /// The file, read when first needed. It is not checked against English: a
    /// test does that for every bundled file.
    fn file(&self) -> Option<&LocaleFile> {
        self.file
            .get_or_init(|| file::parse(self.json).ok())
            .as_ref()
    }
}

/// The texts in English, as `cargo xtask i18n` collected them.
pub fn source() -> &'static LocaleFile {
    static SOURCE: LazyLock<LocaleFile> = LazyLock::new(|| {
        file::parse(SOURCE_JSON).expect("locales/en.json is a valid language file")
    });
    &SOURCE
}

/// The translations that ship with Diddy.
fn bundled() -> impl Iterator<Item = &'static LocaleFile> {
    BUNDLED.iter().filter_map(Bundled::file)
}

/// A language that can be picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    pub code: String,
    pub name: String,
    pub english_name: String,
    /// How much of the interface it translates, in percent.
    pub percent: u8,
    /// Loaded from a file on this device, not shipped with Diddy.
    pub own_file: bool,
}

#[derive(Default)]
struct Languages {
    /// Files loaded on this device, by code; they replace a bundled file of
    /// the same code.
    own: BTreeMap<String, LocaleFile>,
    /// The language on screen.
    active: Option<String>,
    /// [`languages`], until a file is added or removed.
    list: Option<Vec<Language>>,
}

static LANGUAGES: LazyLock<RwLock<Languages>> = LazyLock::new(RwLock::default);
/// `None` while English is on screen. Catalogues are leaked: there is one per
/// language picked in a session, and texts are handed out as `&'static str`.
static ACTIVE: RwLock<Option<&'static Catalog>> = RwLock::new(None);
static BUILT: LazyLock<Mutex<HashMap<u64, &'static Catalog>>> = LazyLock::new(Mutex::default);

fn languages_read() -> std::sync::RwLockReadGuard<'static, Languages> {
    LANGUAGES.read().unwrap_or_else(PoisonError::into_inner)
}

fn languages_write() -> std::sync::RwLockWriteGuard<'static, Languages> {
    LANGUAGES.write().unwrap_or_else(PoisonError::into_inner)
}

/// The file of `code`: this device's own, else the bundled one. English has
/// none (its texts are the keys).
pub fn language_file(code: &str) -> Option<LocaleFile> {
    languages_read().own.get(code).cloned().or_else(|| {
        BUNDLED
            .iter()
            .find(|bundled| bundled.code == code)
            .and_then(Bundled::file)
            .cloned()
    })
}

/// Every language that can be picked, English included, by name.
pub fn languages() -> Vec<Language> {
    if let Some(list) = &languages_read().list {
        return list.clone();
    }
    // Under one lock: the list would never get a file that is added while it
    // is made.
    let mut languages = languages_write();
    let list = list_languages(&languages.own);
    languages.list = Some(list.clone());
    list
}

fn list_languages(own: &BTreeMap<String, LocaleFile>) -> Vec<Language> {
    let source = source();
    let mut list = vec![Language {
        code: ENGLISH.into(),
        name: "English".into(),
        english_name: "English".into(),
        percent: 100,
        own_file: false,
    }];
    let files = bundled()
        .filter(|file| !own.contains_key(&file.meta.code))
        .map(|file| (file, false))
        .chain(own.values().map(|file| (file, true)));
    for (file, own_file) in files {
        list.retain(|language| language.code != file.meta.code);
        list.push(Language {
            code: file.meta.code.clone(),
            name: file.meta.name.clone(),
            english_name: file.meta.english_name.clone(),
            percent: file::completion(file, source),
            own_file,
        });
    }
    list.sort_by_cached_key(|language| language.name.to_lowercase());
    list
}

/// Adds a file loaded on this device (already checked, see [`file::load`]).
/// It takes the place of a bundled file of the same language.
pub fn add_language(file: LocaleFile) {
    let mut languages = languages_write();
    languages.own.insert(file.meta.code.clone(), file);
    languages.list = None;
}

/// Forgets this device's file of `code`; a bundled one shows again.
pub fn remove_language(code: &str) -> bool {
    let mut languages = languages_write();
    languages.list = None;
    languages.own.remove(code).is_some()
}

/// The codes of [`languages`]. Unlike those, whose percentages need every file,
/// it reads none.
fn codes(own: &BTreeMap<String, LocaleFile>) -> Vec<String> {
    let mut codes: Vec<String> = std::iter::once(ENGLISH)
        .chain(BUNDLED.iter().map(|bundled| bundled.code))
        .chain(own.keys().map(String::as_str))
        .map(str::to_owned)
        .collect();
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// The operating system's language, if it names one.
pub fn system_locale() -> Option<String> {
    sys_locale::get_locale()
}

/// Shows the language the preference `pref` (`system` or a code) stands for
/// and returns its code. Call again after adding or removing a file.
pub fn select(pref: &str) -> String {
    let codes = codes(&languages_read().own);
    let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
    let code = resolve(pref, system_locale().as_deref(), &codes);
    let catalog = if code == ENGLISH {
        None
    } else {
        let base = plural::base_language(&code);
        let chain: Vec<LocaleFile> = [
            (base != code).then(|| language_file(base)).flatten(),
            language_file(&code),
        ]
        .into_iter()
        .flatten()
        .collect();
        Some(build(&code, &chain))
    };
    *ACTIVE.write().unwrap_or_else(PoisonError::into_inner) = catalog;
    languages_write().active = Some(code.clone());
    code
}

/// The code of the language on screen.
pub fn active_language() -> String {
    languages_read()
        .active
        .clone()
        .unwrap_or_else(|| ENGLISH.to_owned())
}

/// The catalogue for `chain`, built once per content.
fn build(code: &str, chain: &[LocaleFile]) -> &'static Catalog {
    let mut hasher = DefaultHasher::new();
    code.hash(&mut hasher);
    chain.hash(&mut hasher);
    let fingerprint = hasher.finish();
    let mut built = BUILT.lock().unwrap_or_else(PoisonError::into_inner);
    built.entry(fingerprint).or_insert_with(|| {
        let chain: Vec<&LocaleFile> = chain.iter().collect();
        Box::leak(Box::new(Catalog::new(code, &chain)))
    })
}

fn active() -> Option<&'static Catalog> {
    *ACTIVE.read().unwrap_or_else(PoisonError::into_inner)
}

/// `key` (an English text) in the language on screen. Prefer [`t!`] for
/// literals, so `cargo xtask i18n` finds them.
pub fn text(key: &str) -> &str {
    match active() {
        Some(catalog) => catalog.text(None, key),
        None => key,
    }
}

/// `key` in `context`, see [`tc!`].
pub fn text_in<'a>(context: &str, key: &'a str) -> &'a str {
    match active() {
        Some(catalog) => catalog.text(Some(context), key),
        None => key,
    }
}

/// The form of a plural text for `count`, see [`tn!`].
pub fn plural<'a>(context: Option<&str>, one: &'a str, other: &'a str, count: u64) -> &'a str {
    match active() {
        Some(catalog) => catalog.plural(context, one, other, count),
        None => catalog::english_plural(one, other, count),
    }
}

/// A count for [`tn!`]; negative numbers count as 0.
pub fn count<N: TryInto<u64>>(n: N) -> u64 {
    n.try_into().unwrap_or(0)
}

/// A text of the interface, written in English: `t!("Language")` gives a
/// `&'static str`; with placeholders, `t!("Hello {{name}}", name = x)` gives
/// a `String`.
#[macro_export]
macro_rules! t {
    ($text:literal $(,)?) => {
        $crate::text($text)
    };
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::fill(
            $crate::text($text),
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),+],
        )
    };
}

/// A text whose English wording means different things:
/// `tc!("verb", "Open")`. Placeholders as with [`t!`].
#[macro_export]
macro_rules! tc {
    ($context:literal, $text:literal $(,)?) => {
        $crate::text_in($context, $text)
    };
    ($context:literal, $text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::fill(
            $crate::text_in($context, $text),
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),+],
        )
    };
}

/// A text that depends on a number: `tn!("{{count}} member", "{{count}}
/// members", n)` with the English singular and plural; `{{count}}` is `n`.
/// More placeholders as with [`t!`].
#[macro_export]
macro_rules! tn {
    ($one:literal, $other:literal, $count:expr $(, $name:ident = $value:expr)* $(,)?) => {{
        let count = $crate::count($count);
        $crate::fill(
            $crate::plural(None, $one, $other, count),
            &[("count", &count as &dyn ::std::fmt::Display) $(, (stringify!($name), &$value as &dyn ::std::fmt::Display))*],
        )
    }};
}

/// Marks a text kept in a constant for translation without translating it:
/// show it with [`text`].
#[macro_export]
macro_rules! t_mark {
    ($text:literal $(,)?) => {
        $text
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const GERMAN: &str = r#"{
        "_meta": {"code": "de", "name": "Deutsch", "englishName": "German", "authors": []},
        "texts": {"Language": "Sprache"}
    }"#;

    #[test]
    fn the_source_and_the_bundled_files_are_valid() {
        let source = source();
        assert_eq!(source.meta.code, ENGLISH);
        for (key, text) in &source.entries {
            assert_eq!(text.form(plural::Category::Other), key.text, "{key}");
        }
        for bundled in &BUNDLED {
            let file = file::parse(bundled.json).expect("parses");
            assert_eq!(file.meta.code, bundled.code);
            let problems = file::check(&file, source);
            assert!(
                problems.is_empty(),
                "locales/{}.json (stale texts: update or remove them):\n{}",
                file.meta.code,
                file::describe(&problems, usize::MAX)
            );
        }
    }

    #[test]
    fn german_covers_at_least_95_percent_of_english() {
        let file = file::load(include_str!("../locales/de.json"), source()).unwrap();
        assert!(file::completion(&file, source()) >= 95);
    }

    // One test, as it changes the language of the whole process.
    #[test]
    fn selecting_a_language_translates_the_macros() {
        assert_eq!(t!("Language"), "Language");
        assert_eq!(t!("Hello {{name}}", name = "Ann"), "Hello Ann");
        assert_eq!(
            tn!("{{count}} member", "{{count}} members", 1usize),
            "1 member"
        );
        assert_eq!(
            tn!("{{count}} member", "{{count}} members", -4),
            "0 members"
        );
        assert_eq!(tc!("verb", "Open"), "Open");
        assert_eq!(text(t_mark!("Small")), "Small");

        // Picking a language reads its file only; the list of them reads all.
        assert_eq!(select("en"), "en");
        assert!(BUNDLED.iter().all(|bundled| bundled.file.get().is_none()));
        let mut listed: Vec<String> = languages().into_iter().map(|l| l.code).collect();
        listed.sort_unstable();
        assert_eq!(listed, codes(&BTreeMap::new()));

        // The test file is not checked against the source.
        let german = file::parse(GERMAN).unwrap();
        add_language(german);
        assert!(languages().iter().any(|l| l.code == "de" && l.own_file));
        assert_eq!(select("de-AT"), "de");
        assert_eq!(active_language(), "de");
        assert_eq!(t!("Language"), "Sprache");
        assert_eq!(t!("Untranslated"), "Untranslated");
        let first = active().map(|c| c as *const Catalog);
        select("de");
        assert_eq!(active().map(|c| c as *const Catalog), first, "built once");

        // German ships with Diddy, so removing this device's file shows it again.
        assert!(remove_language("de"));
        assert_eq!(select("de"), "de");
        assert_eq!(t!("Language"), "Sprache");
    }

    /// The files are loaded in the background while the settings ask for the
    /// list. A list made at that moment lacked the new file and was kept.
    #[test]
    fn a_file_added_while_the_list_is_made_is_in_it() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        let file = file::parse(&GERMAN.replace("\"de\"", "\"qlr\"")).unwrap();
        let done = AtomicBool::new(false);
        let missing = std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        languages();
                    }
                });
            }
            let missing = (0..100).find(|_| {
                remove_language("qlr");
                std::thread::sleep(Duration::from_micros(200));
                add_language(file.clone());
                // The other threads finish the lists they had begun.
                std::thread::sleep(Duration::from_millis(5));
                !languages().iter().any(|language| language.code == "qlr")
            });
            done.store(true, Ordering::Relaxed);
            missing
        });
        remove_language("qlr");
        assert_eq!(missing, None);
    }
}
