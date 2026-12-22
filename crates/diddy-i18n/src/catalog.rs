//! Looking texts up in a language, and which language a preference means.

use std::collections::HashMap;

use crate::file::{LocaleFile, Text};
use crate::plural::{self, Category};

/// The preference that follows the operating system.
pub const SYSTEM: &str = "system";
/// The language of the source texts, and the last fallback.
pub const ENGLISH: &str = "en";

/// The texts of one language, its base language's filling the gaps: `pt-BR`
/// falls back to `pt`, then to English (the key itself).
#[derive(Debug, Default)]
pub struct Catalog {
    code: String,
    texts: HashMap<String, Text>,
    contexts: HashMap<String, HashMap<String, Text>>,
}

impl Catalog {
    /// `chain` from the most general file to the most specific one; later
    /// files win. Empty texts count as missing.
    pub fn new(code: &str, chain: &[&LocaleFile]) -> Self {
        let mut catalog = Catalog {
            code: code.to_owned(),
            ..Catalog::default()
        };
        for file in chain {
            for (key, text) in &file.entries {
                let text = match text {
                    Text::Single(single) if single.trim().is_empty() => continue,
                    Text::Single(_) => text.clone(),
                    Text::Plural(forms) => {
                        let forms: std::collections::BTreeMap<Category, String> = forms
                            .iter()
                            .filter(|(_, form)| !form.trim().is_empty())
                            .map(|(category, form)| (*category, form.clone()))
                            .collect();
                        if !forms.contains_key(&Category::Other) {
                            continue;
                        }
                        Text::Plural(forms)
                    }
                };
                let texts = match &key.context {
                    None => &mut catalog.texts,
                    Some(context) => catalog.contexts.entry(context.clone()).or_default(),
                };
                texts.insert(key.text.clone(), text);
            }
        }
        catalog
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    fn get(&self, context: Option<&str>, key: &str) -> Option<&Text> {
        match context {
            None => self.texts.get(key),
            Some(context) => self.contexts.get(context)?.get(key),
        }
    }

    /// The translation of `key`, else `key` (English).
    pub fn text<'a>(&'a self, context: Option<&str>, key: &'a str) -> &'a str {
        match self.get(context, key) {
            Some(text) => text.form(Category::Other),
            None => key,
        }
    }

    /// The form of a plural text for `count`; English's forms are `one` and
    /// `other`, `other` being the key.
    pub fn plural<'a>(
        &'a self,
        context: Option<&str>,
        one: &'a str,
        other: &'a str,
        count: u64,
    ) -> &'a str {
        match self.get(context, other) {
            Some(text) => text.form(plural::category(&self.code, count)),
            None => english_plural(one, other, count),
        }
    }
}

/// English's form for `count`.
pub fn english_plural<'a>(one: &'a str, other: &'a str, count: u64) -> &'a str {
    if count == 1 { one } else { other }
}

/// `de_AT.UTF-8`, `de-at` or `de-AT` → `de-AT`; `C` and `POSIX` name no
/// language.
pub fn normalize_locale(locale: &str) -> Option<String> {
    let locale = locale.split(['.', '@']).next().unwrap_or_default().trim();
    let mut parts = locale.split(['_', '-']).filter(|part| !part.is_empty());
    let language = parts.next()?.to_ascii_lowercase();
    if !(2..=3).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let mut code = language;
    for part in parts {
        code.push('-');
        match part.len() {
            2 => code.push_str(&part.to_ascii_uppercase()),
            // A script: Hant, Latn.
            4 => {
                let mut chars = part.chars();
                code.extend(chars.next().map(|c| c.to_ascii_uppercase()));
                code.push_str(&chars.as_str().to_ascii_lowercase());
            }
            _ => code.push_str(part),
        }
    }
    Some(code)
}

/// The language to show for the preference `pref` (`system` or a code), the
/// system's locale `system` and the languages there are: the same code, else
/// its base language, else a variant of that base, else English.
pub fn resolve(pref: &str, system: Option<&str>, available: &[&str]) -> String {
    let wanted = if pref == SYSTEM {
        system.and_then(normalize_locale)
    } else {
        normalize_locale(pref)
    };
    let Some(wanted) = wanted else {
        return ENGLISH.to_owned();
    };
    let base = plural::base_language(&wanted);
    let found = available
        .iter()
        .find(|code| code.eq_ignore_ascii_case(&wanted))
        .or_else(|| {
            available
                .iter()
                .find(|code| code.eq_ignore_ascii_case(base))
        })
        .or_else(|| {
            let mut variants: Vec<&&str> = available
                .iter()
                .filter(|code| plural::base_language(code).eq_ignore_ascii_case(base))
                .collect();
            variants.sort();
            variants.first().copied()
        });
    found.map_or(ENGLISH, |code| *code).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::parse;

    fn file(code: &str, texts: &str) -> LocaleFile {
        parse(&format!(
            r#"{{"_meta": {{"code": "{code}", "name": "x", "englishName": "x"}}, {texts}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn variants_fall_back_to_their_base_language_then_english() {
        let pt = file("pt", r#""texts": {"Yes": "Sim", "No": "Não", "Maybe": ""}"#);
        let br = file(
            "pt-BR",
            r#""texts": {"No": "Nãoo"}, "contexts": {"verb": {"Open": "Abrir"}}"#,
        );
        let catalog = Catalog::new("pt-BR", &[&pt, &br]);
        assert_eq!(catalog.text(None, "Yes"), "Sim");
        assert_eq!(catalog.text(None, "No"), "Nãoo");
        assert_eq!(catalog.text(None, "Maybe"), "Maybe");
        assert_eq!(catalog.text(None, "Open"), "Open");
        assert_eq!(catalog.text(Some("verb"), "Open"), "Abrir");
        assert_eq!(catalog.text(Some("noun"), "Open"), "Open");
    }

    #[test]
    fn plurals_follow_the_language_rules() {
        let ru = file(
            "ru",
            r#""texts": {"{{count}} files": {"one": "{{count}} файл", "few": "{{count}} файла", "other": "{{count}} файлов"}}"#,
        );
        let catalog = Catalog::new("ru", &[&ru]);
        let form = |n| catalog.plural(None, "{{count}} file", "{{count}} files", n);
        assert_eq!(form(21), "{{count}} файл");
        assert_eq!(form(3), "{{count}} файла");
        // "many" is missing: "other" stands in.
        assert_eq!(form(5), "{{count}} файлов");
        assert_eq!(catalog.plural(None, "a dog", "dogs", 1), "a dog");
        assert_eq!(catalog.plural(None, "a dog", "dogs", 0), "dogs");
    }

    #[test]
    fn locales_are_normalized() {
        assert_eq!(normalize_locale("de_AT.UTF-8").as_deref(), Some("de-AT"));
        assert_eq!(normalize_locale("pt-br").as_deref(), Some("pt-BR"));
        assert_eq!(
            normalize_locale("zh-hant-tw").as_deref(),
            Some("zh-Hant-TW")
        );
        assert_eq!(normalize_locale("sr_RS@latin").as_deref(), Some("sr-RS"));
        assert_eq!(normalize_locale("C"), None);
        assert_eq!(normalize_locale("POSIX"), None);
        assert_eq!(normalize_locale(""), None);
    }

    #[test]
    fn preferences_resolve_to_an_available_language() {
        let available = ["de", "en", "pt-BR", "pt-PT"];
        assert_eq!(resolve(SYSTEM, Some("de_AT.UTF-8"), &available), "de");
        assert_eq!(resolve(SYSTEM, Some("pt_BR"), &available), "pt-BR");
        assert_eq!(resolve(SYSTEM, Some("pt"), &available), "pt-BR");
        assert_eq!(resolve(SYSTEM, Some("fr_FR"), &available), "en");
        assert_eq!(resolve(SYSTEM, None, &available), "en");
        assert_eq!(resolve("de", Some("fr"), &available), "de");
        // A file that was removed: the closest one there is.
        assert_eq!(resolve("de-CH", None, &available), "de");
        assert_eq!(resolve("xx", None, &available), "en");
    }
}
