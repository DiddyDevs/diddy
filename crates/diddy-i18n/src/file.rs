//! Language files: `locales/<code>.json` in the repository, or a file someone
//! loads in Settings → Appearance (docs/translating.md).
//!
//! ```json
//! {
//!   "_meta": { "code": "de", "name": "Deutsch", "englishName": "German", "authors": [] },
//!   "texts": {
//!     "Language": "Sprache",
//!     "{{count}} members": { "one": "{{count}} Mitglied", "other": "{{count}} Mitglieder" }
//!   },
//!   "contexts": {
//!     "verb": { "Open": "Öffnen" }
//!   }
//! }
//! ```
//!
//! A text's key is its English wording (for plurals the "other" form); a
//! context tells apart English words that translate differently. `{{name}}`
//! is a placeholder; a plural form may leave out `{{count}}`. Texts a file
//! leaves out stay English.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

use crate::json::{self, Node};
use crate::plural::{self, Category};

/// The biggest language file that may be loaded.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// The longest name [`name_in`] takes from a file nobody checked.
const MAX_NAME_CHARS: usize = 60;

const META: &str = "_meta";
const TEXTS: &str = "texts";
const CONTEXTS: &str = "contexts";

/// Who a language file is for and by.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Meta {
    /// `de`, `pt-BR`: a BCP 47 language code.
    pub code: String,
    /// The language's own name: "Deutsch".
    pub name: String,
    /// Its English name: "German".
    pub english_name: String,
    pub authors: Vec<String>,
}

/// Which text an entry translates.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub context: Option<String>,
    /// The English text; for plurals its "other" form.
    pub text: String,
}

impl Key {
    pub fn new(context: Option<&str>, text: &str) -> Self {
        Self {
            context: context.map(str::to_owned),
            text: text.to_owned(),
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", json::quote(&self.text))?;
        if let Some(context) = &self.context {
            write!(f, " (context {})", json::quote(context))?;
        }
        Ok(())
    }
}

/// A text in one language.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Text {
    Single(String),
    /// Forms by plural category; "other" is always there.
    Plural(BTreeMap<Category, String>),
}

impl Text {
    /// The form for `category`, else "other".
    pub fn form(&self, category: Category) -> &str {
        match self {
            Text::Single(text) => text,
            Text::Plural(forms) => forms
                .get(&category)
                .or_else(|| forms.get(&Category::Other))
                .map_or("", String::as_str),
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Text::Single(text) => text.trim().is_empty(),
            Text::Plural(forms) => forms.values().all(|form| form.trim().is_empty()),
        }
    }

    fn write(&self, indent: usize) -> String {
        match self {
            Text::Single(text) => json::quote(text),
            Text::Plural(forms) => {
                let entries: Vec<(String, String)> = forms
                    .iter()
                    .map(|(category, form)| (category.name().to_owned(), json::quote(form)))
                    .collect();
                json::object(&entries, indent)
            }
        }
    }
}

/// One language: its meta data and its texts in file order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocaleFile {
    pub meta: Meta,
    pub entries: Vec<(Key, Text)>,
}

/// Something wrong with a language file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Where: a key, `_meta.code`, or empty for the whole file.
    pub place: String,
    pub message: String,
    /// The text is no longer in English (reworded or removed). The app skips
    /// such entries; the files in the repository may not have any.
    pub stale: bool,
}

impl Problem {
    fn error(place: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            place: place.into(),
            message: message.into(),
            stale: false,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.place.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.place, self.message)
        }
    }
}

/// At most `limit` problems, one a line, for the settings page.
pub fn describe(problems: &[Problem], limit: usize) -> String {
    let mut lines: Vec<String> = problems
        .iter()
        .take(limit)
        .map(Problem::to_string)
        .collect();
    if problems.len() > limit {
        lines.push(format!("… and {} more", problems.len() - limit));
    }
    lines.join("\n")
}

/// Whether `code` looks like `de`, `pt-BR` or `zh-Hant-TW`.
pub fn valid_code(code: &str) -> bool {
    let mut parts = code.split('-');
    let language = parts.next().unwrap_or_default();
    (2..=3).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_lowercase())
        && parts.all(|part| {
            (2..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// The names of the placeholders in `text`, sorted, without duplicates.
pub fn placeholders(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find("}}") else { break };
        let name = rest[..end].trim();
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            names.push(name);
            rest = &rest[end + 2..];
        }
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// `text` with every `{{name}}` of `args` filled in; unknown ones stay.
pub fn fill(text: &str, args: &[(&str, &dyn fmt::Display)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let value = after.find("}}").and_then(|end| {
            let name = after[..end].trim();
            args.iter()
                .find(|(arg, _)| *arg == name)
                .map(|(_, value)| (end, value))
        });
        match value {
            Some((end, value)) => {
                let _ = write!(out, "{value}");
                rest = &after[end + 2..];
            }
            None => {
                out.push_str("{{");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Reads a language file. Fails with every problem of its form; whether its
/// texts fit the English ones is [`check`]'s job.
pub fn parse(text: &str) -> Result<LocaleFile, Vec<Problem>> {
    let node = json::parse(text).map_err(|err| {
        vec![Problem::error(
            "",
            format!("The file is not valid JSON: {err}"),
        )]
    })?;
    let Node::Object(top) = node else {
        return Err(vec![Problem::error("", "The file is not a JSON object.")]);
    };
    let mut problems = Vec::new();
    let mut meta = None;
    let mut entries = Vec::new();
    for (name, value) in top {
        match name.as_str() {
            META => meta = parse_meta(&value, &mut problems),
            TEXTS => parse_texts(None, &value, TEXTS, &mut entries, &mut problems),
            CONTEXTS => match value {
                Node::Object(contexts) => {
                    for (context, texts) in contexts {
                        let place = format!("{CONTEXTS}.{context}");
                        parse_texts(Some(&context), &texts, &place, &mut entries, &mut problems);
                    }
                }
                other => problems.push(Problem::error(
                    CONTEXTS,
                    format!("Must be an object of contexts, not {}.", other.kind()),
                )),
            },
            _ => problems.push(Problem::error(
                name,
                "Unknown section; a language file has \"_meta\", \"texts\" and \"contexts\".",
            )),
        }
    }
    if meta.is_none() && !problems.iter().any(|p| p.place.starts_with(META)) {
        problems.push(Problem::error(META, "\"_meta\" is missing."));
    }
    match meta {
        Some(meta) if problems.is_empty() => Ok(LocaleFile { meta, entries }),
        _ => Err(problems),
    }
}

fn parse_meta(node: &Node, problems: &mut Vec<Problem>) -> Option<Meta> {
    let Node::Object(fields) = node else {
        problems.push(Problem::error(META, "\"_meta\" must be an object."));
        return None;
    };
    let text = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| match value {
                Node::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
                _ => None,
            })
    };
    let before = problems.len();
    let code = text("code").filter(|code| valid_code(code));
    if code.is_none() {
        problems.push(Problem::error(
            "_meta.code",
            "Must be a language code like \"de\" or \"pt-BR\".",
        ));
    }
    let name = text("name");
    if name.is_none() {
        problems.push(Problem::error(
            "_meta.name",
            "The language's own name is missing.",
        ));
    }
    let english_name = text("englishName");
    if english_name.is_none() {
        problems.push(Problem::error(
            "_meta.englishName",
            "The language's English name is missing.",
        ));
    }
    let authors = match fields
        .iter()
        .find(|(key, _)| key == "authors")
        .map(|(_, v)| v)
    {
        None => Vec::new(),
        Some(Node::Array(items)) if items.iter().all(|i| matches!(i, Node::String(_))) => items
            .iter()
            .filter_map(|item| match item {
                Node::String(author) => Some(author.clone()),
                _ => None,
            })
            .collect(),
        Some(_) => {
            problems.push(Problem::error("_meta.authors", "Must be a list of names."));
            Vec::new()
        }
    };
    if problems.len() > before {
        return None;
    }
    Some(Meta {
        code: code?,
        name: name?,
        english_name: english_name?,
        authors,
    })
}

fn parse_texts(
    context: Option<&str>,
    node: &Node,
    place: &str,
    entries: &mut Vec<(Key, Text)>,
    problems: &mut Vec<Problem>,
) {
    let Node::Object(texts) = node else {
        problems.push(Problem::error(
            place,
            format!("Must be an object of texts, not {}.", node.kind()),
        ));
        return;
    };
    for (english, value) in texts {
        let key = Key::new(context, english);
        match value {
            Node::String(text) => entries.push((key, Text::Single(text.clone()))),
            Node::Object(forms) => {
                let mut plural = BTreeMap::new();
                let mut ok = true;
                for (name, form) in forms {
                    match (Category::from_name(name), form) {
                        (Some(category), Node::String(form)) => {
                            plural.insert(category, form.clone());
                        }
                        _ => {
                            ok = false;
                            problems.push(Problem::error(
                                key.to_string(),
                                format!(
                                    "\"{name}\" is not a plural form; use zero, one, two, few, many and other, each with a text."
                                ),
                            ));
                        }
                    }
                }
                if !plural.contains_key(&Category::Other) {
                    ok = false;
                    problems.push(Problem::error(
                        key.to_string(),
                        "A plural text needs the form \"other\".",
                    ));
                }
                if ok {
                    entries.push((key, Text::Plural(plural)));
                }
            }
            other => problems.push(Problem::error(
                key.to_string(),
                format!("Must be a text or plural forms, not {}.", other.kind()),
            )),
        }
    }
}

/// Compares `file` with the English source: texts English no longer has,
/// plural forms where English has none (or the reverse) and placeholders that
/// do not match.
pub fn check(file: &LocaleFile, source: &LocaleFile) -> Vec<Problem> {
    let english: BTreeMap<&Key, &Text> = source.entries.iter().map(|(k, t)| (k, t)).collect();
    let mut problems = Vec::new();
    for (key, text) in &file.entries {
        let Some(english) = english.get(key) else {
            problems.push(Problem {
                place: key.to_string(),
                message: "English has no such text (any more).".into(),
                stale: true,
            });
            continue;
        };
        let (wanted, forms): (Vec<&str>, Vec<&str>) = match (english, text) {
            (Text::Single(english), Text::Single(text)) => (placeholders(english), vec![text]),
            (Text::Plural(english), Text::Plural(forms)) => (
                english
                    .values()
                    .flat_map(|form| placeholders(form))
                    .collect(),
                forms.values().map(String::as_str).collect(),
            ),
            (Text::Single(_), Text::Plural(_)) => {
                problems.push(Problem::error(
                    key.to_string(),
                    "English has one form here; give a text, not plural forms.",
                ));
                continue;
            }
            (Text::Plural(_), Text::Single(_)) => {
                problems.push(Problem::error(
                    key.to_string(),
                    "This text depends on a number; give plural forms like {\"one\": …, \"other\": …}.",
                ));
                continue;
            }
        };
        let plural = matches!(text, Text::Plural(_));
        let mut missing: Vec<&str> = Vec::new();
        let mut extra: Vec<&str> = Vec::new();
        for form in forms {
            let have = placeholders(form);
            missing.extend(
                wanted
                    .iter()
                    .filter(|name| !have.contains(name) && !(plural && **name == "count")),
            );
            extra.extend(have.iter().filter(|name| !wanted.contains(name)));
        }
        for (names, message) in [
            (missing, "is missing"),
            (extra, "does not exist in English"),
        ] {
            let mut names = names;
            names.sort_unstable();
            names.dedup();
            for name in names {
                problems.push(Problem::error(
                    key.to_string(),
                    format!("The placeholder {{{{{name}}}}} {message}."),
                ));
            }
        }
    }
    problems
}

/// Reads a language file someone picked: problems of its form or of its
/// texts fail it, texts English no longer has are left out.
pub fn load(text: &str, source: &LocaleFile) -> Result<LocaleFile, Vec<Problem>> {
    let mut file = parse(text)?;
    let problems = check(&file, source);
    let (stale, errors): (Vec<Problem>, Vec<Problem>) =
        problems.into_iter().partition(|problem| problem.stale);
    if !errors.is_empty() {
        return Err(errors);
    }
    if !stale.is_empty() {
        let known: std::collections::HashSet<&Key> =
            source.entries.iter().map(|(k, _)| k).collect();
        file.entries.retain(|(key, _)| known.contains(key));
    }
    Ok(file)
}

/// The language's own name in a file that [`load`] refused, if it still says
/// one that fits a line.
pub fn name_in(text: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let name = json.get(META)?.get("name")?.as_str()?.trim();
    let fits = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control);
    fits.then(|| name.to_owned())
}

/// The share of English texts `file` translates, 0 to 100, rounded down.
pub fn completion(file: &LocaleFile, source: &LocaleFile) -> u8 {
    if source.entries.is_empty() {
        return 100;
    }
    let done: std::collections::HashSet<&Key> = file
        .entries
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(key, _)| key)
        .collect();
    let translated = source
        .entries
        .iter()
        .filter(|(key, _)| done.contains(key))
        .count();
    u8::try_from(translated * 100 / source.entries.len()).unwrap_or(100)
}

/// A complete file to translate: every English text in English order, with
/// the translation where `file` has one, else in English. Plural texts get
/// the forms `meta`'s language needs.
pub fn template(meta: &Meta, file: Option<&LocaleFile>, source: &LocaleFile) -> LocaleFile {
    let translated: BTreeMap<&Key, &Text> = file
        .map(|file| file.entries.iter().map(|(k, t)| (k, t)).collect())
        .unwrap_or_default();
    let entries = source
        .entries
        .iter()
        .map(|(key, english)| {
            let text = match (translated.get(key), english) {
                (Some(text), _) => (*text).clone(),
                (None, Text::Single(english)) => Text::Single(english.clone()),
                (None, Text::Plural(_)) => Text::Plural(
                    plural::categories(&meta.code)
                        .into_iter()
                        .map(|category| (category, english.form(category).to_owned()))
                        .collect(),
                ),
            };
            (key.clone(), text)
        })
        .collect();
    LocaleFile {
        meta: meta.clone(),
        entries,
    }
}

/// `file` as JSON, ready to save.
pub fn write(file: &LocaleFile) -> String {
    let meta = &file.meta;
    let authors = format!(
        "[{}]",
        meta.authors
            .iter()
            .map(|author| json::quote(author))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let meta = json::object(
        &[
            ("code".into(), json::quote(&meta.code)),
            ("name".into(), json::quote(&meta.name)),
            ("englishName".into(), json::quote(&meta.english_name)),
            ("authors".into(), authors),
        ],
        2,
    );
    let texts: Vec<(String, String)> = file
        .entries
        .iter()
        .filter(|(key, _)| key.context.is_none())
        .map(|(key, text)| (key.text.clone(), text.write(4)))
        .collect();
    let mut contexts: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for (key, text) in &file.entries {
        let Some(context) = &key.context else {
            continue;
        };
        let entry = (key.text.clone(), text.write(6));
        match contexts.iter_mut().find(|(c, _)| c == context) {
            Some((_, entries)) => entries.push(entry),
            None => contexts.push((context.clone(), vec![entry])),
        }
    }
    let mut top = vec![
        (META.to_owned(), meta),
        (TEXTS.to_owned(), json::object(&texts, 2)),
    ];
    if !contexts.is_empty() {
        let contexts: Vec<(String, String)> = contexts
            .into_iter()
            .map(|(context, entries)| (context, json::object(&entries, 4)))
            .collect();
        top.push((CONTEXTS.to_owned(), json::object(&contexts, 2)));
    }
    let mut out = json::object(&top, 0);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> LocaleFile {
        parse(
            r#"{
              "_meta": {"code": "en", "name": "English", "englishName": "English", "authors": []},
              "texts": {
                "Language": "Language",
                "Hello {{name}}": "Hello {{name}}",
                "{{count}} members": {"one": "{{count}} member", "other": "{{count}} members"}
              },
              "contexts": {"verb": {"Open": "Open"}}
            }"#,
        )
        .unwrap()
    }

    const GERMAN_META: &str =
        r#""_meta": {"code": "de", "name": "Deutsch", "englishName": "German", "authors": ["A"]}"#;

    fn german(texts: &str) -> String {
        format!("{{{GERMAN_META}, \"texts\": {{{texts}}}}}")
    }

    #[test]
    fn a_file_reads_with_its_contexts_and_plurals() {
        let file = source();
        assert_eq!(file.meta.code, "en");
        assert_eq!(file.entries.len(), 4);
        assert_eq!(file.entries[3].0, Key::new(Some("verb"), "Open"));
        assert_eq!(file.entries[2].1.form(Category::One), "{{count}} member");
        assert_eq!(file.entries[2].1.form(Category::Few), "{{count}} members");
    }

    #[test]
    fn written_files_read_back_the_same() {
        let file = source();
        let text = write(&file);
        assert!(text.starts_with("{\n  \"_meta\": {\n    \"code\": \"en\","));
        assert!(text.contains("\n  \"texts\": {\n    \"Language\": \"Language\",\n"));
        assert!(text.contains("\"{{count}} members\": {\n      \"one\": \"{{count}} member\",\n"));
        assert_eq!(parse(&text).unwrap(), file);
    }

    #[test]
    fn broken_files_name_every_problem() {
        assert_eq!(
            parse("[1]").unwrap_err()[0].message,
            "The file is not a JSON object."
        );
        assert!(
            parse("{").unwrap_err()[0]
                .message
                .starts_with("The file is not valid JSON")
        );
        assert_eq!(parse("{}").unwrap_err()[0].place, "_meta");
        let problems = parse(
            r#"{"_meta": {"code": "German", "name": " ", "authors": "me"},
                "texts": {"a": 1, "b": {"one": "x"}, "c": {"lots": "x", "other": "y"}},
                "extra": {}}"#,
        )
        .unwrap_err();
        let places: Vec<&str> = problems.iter().map(|p| p.place.as_str()).collect();
        assert_eq!(
            places,
            [
                "_meta.code",
                "_meta.name",
                "_meta.englishName",
                "_meta.authors",
                "\"a\"",
                "\"b\"",
                "\"c\"",
                "extra"
            ]
        );
    }

    #[test]
    fn codes_follow_bcp_47() {
        for code in ["de", "pt-BR", "zh-Hant-TW", "gsw"] {
            assert!(valid_code(code), "{code}");
        }
        for code in ["", "D", "german", "de_DE", "de-", "DE"] {
            assert!(!valid_code(code), "{code}");
        }
    }

    #[test]
    fn placeholders_are_found_and_filled() {
        assert_eq!(
            placeholders("{{b}} and {{ a }} and {{b}} {{}} {{x y}}"),
            ["a", "b"]
        );
        let name = "Ann";
        assert_eq!(
            fill(
                "Hi {{name}}, {{ count }} new {{other}}",
                &[("name", &name), ("count", &3)]
            ),
            "Hi Ann, 3 new {{other}}"
        );
        assert_eq!(fill("{{ unclosed", &[]), "{{ unclosed");
    }

    #[test]
    fn translations_are_checked_against_english() {
        let file = parse(&german(
            r#""Language": "Sprache",
               "Hello {{name}}": "Hallo {{nom}}",
               "{{count}} members": {"one": "ein Mitglied", "other": "{{count}} Mitglieder"},
               "Gone": "Weg""#,
        ))
        .unwrap();
        let problems = check(&file, &source());
        let lines: Vec<String> = problems.iter().map(Problem::to_string).collect();
        assert_eq!(
            lines,
            [
                "\"Hello {{name}}\": The placeholder {{name}} is missing.",
                "\"Hello {{name}}\": The placeholder {{nom}} does not exist in English.",
                "\"Gone\": English has no such text (any more).",
            ]
        );
        assert!(problems[2].stale && !problems[0].stale);
    }

    #[test]
    fn plural_and_single_texts_must_match_english() {
        let file = parse(&german(
            r#""Language": {"other": "Sprache"}, "{{count}} members": "Mitglieder""#,
        ))
        .unwrap();
        assert_eq!(check(&file, &source()).len(), 2);
    }

    #[test]
    fn loading_drops_stale_texts_but_fails_on_errors() {
        let file = load(
            &german(r#""Language": "Sprache", "Gone": "Weg""#),
            &source(),
        )
        .unwrap();
        assert_eq!(file.entries.len(), 1);
        let err = load(&german(r#""Hello {{name}}": "Hallo""#), &source()).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(
            describe(&[err[0].clone(), err[0].clone(), err[0].clone()], 2),
            "\"Hello {{name}}\": The placeholder {{name}} is missing.\n\
             \"Hello {{name}}\": The placeholder {{name}} is missing.\n… and 1 more"
        );
    }

    #[test]
    fn a_refused_file_still_says_its_language() {
        let refused = german(r#""Hello {{name}}": "Hallo""#);
        assert!(load(&refused, &source()).is_err());
        assert_eq!(name_in(&refused).as_deref(), Some("Deutsch"));
        for name in [
            "1",
            "\" \"",
            "\"a\\nb\"",
            &format!("\"{}\"", "x".repeat(61)),
        ] {
            let text = format!("{{\"_meta\": {{\"name\": {name}}}}}");
            assert_eq!(name_in(&text), None, "{text}");
        }
        for text in ["", "[]", "{", r#"{"_meta": "Deutsch"}"#] {
            assert_eq!(name_in(text), None, "{text}");
        }
    }

    #[test]
    fn completion_counts_translated_texts() {
        let file = parse(&german(r#""Language": "Sprache", "Hello {{name}}": " ""#)).unwrap();
        assert_eq!(completion(&file, &source()), 25);
        assert_eq!(completion(&source(), &source()), 100);
    }

    #[test]
    fn templates_list_every_text_in_english_order() {
        let german = parse(&german(r#""Hello {{name}}": "Hallo {{name}}""#)).unwrap();
        let template = template(&german.meta, Some(&german), &source());
        let texts: Vec<&str> = template
            .entries
            .iter()
            .map(|(_, t)| t.form(Category::Other))
            .collect();
        assert_eq!(
            texts,
            ["Language", "Hallo {{name}}", "{{count}} members", "Open"]
        );
        assert_eq!(template.meta.code, "de");

        let russian = Meta {
            code: "ru".into(),
            ..german.meta
        };
        let template = super::template(&russian, None, &source());
        let Text::Plural(forms) = &template.entries[2].1 else {
            panic!("plural")
        };
        assert_eq!(
            forms.keys().copied().collect::<Vec<_>>(),
            [
                Category::One,
                Category::Few,
                Category::Many,
                Category::Other
            ]
        );
        assert_eq!(forms[&Category::Few], "{{count}} members");
        assert_eq!(forms[&Category::One], "{{count}} member");
    }
}
