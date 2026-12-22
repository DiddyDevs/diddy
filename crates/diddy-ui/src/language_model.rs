//! The language picker of Settings → Appearance (#82): what its rows say and
//! which one is picked.

use diddy_i18n::{Language, SYSTEM, t};

/// The picker's rows: "System (…)" first, then every language by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picker {
    pub labels: Vec<String>,
    /// The `language` setting each row stands for; the first is `system`.
    pub prefs: Vec<String>,
    pub selected: usize,
}

/// How a language is named in the picker: with how much of it is done, and
/// whether it is a file of this device.
pub fn label(language: &Language) -> String {
    let label = if language.percent < 100 {
        t!(
            "{{name}} · {{percent}} %",
            name = language.name,
            percent = language.percent
        )
    } else {
        language.name.clone()
    };
    if language.own_file {
        t!("{{language}} (own file)", language = label)
    } else {
        label
    }
}

/// The picker for `languages`, with `active` on screen and the setting `pref`.
/// A setting no language matches any more selects the one on screen.
pub fn picker(languages: &[Language], active: &str, pref: &str) -> Picker {
    let active_name = languages
        .iter()
        .find(|language| language.code == active)
        .map_or(active, |language| language.name.as_str());
    let mut labels = vec![t!("System ({{name}})", name = active_name)];
    let mut prefs = vec![SYSTEM.to_owned()];
    for language in languages {
        labels.push(label(language));
        prefs.push(language.code.clone());
    }
    let selected = if pref == SYSTEM {
        0
    } else {
        let row = |code: &str| prefs.iter().position(|p| p.eq_ignore_ascii_case(code));
        row(pref).or_else(|| row(active)).unwrap_or(0)
    };
    Picker {
        labels,
        prefs,
        selected,
    }
}

/// The language of this device's own file that is on screen, which can be
/// removed.
pub fn removable<'a>(languages: &'a [Language], active: &str) -> Option<&'a Language> {
    languages
        .iter()
        .find(|language| language.code == active && language.own_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn language(code: &str, name: &str, percent: u8, own_file: bool) -> Language {
        Language {
            code: code.into(),
            name: name.into(),
            english_name: name.into(),
            percent,
            own_file,
        }
    }

    fn languages() -> Vec<Language> {
        vec![
            language("de", "Deutsch", 87, false),
            language("en", "English", 100, false),
            language("tlh", "tlhIngan Hol", 100, true),
        ]
    }

    #[test]
    fn rows_name_the_language_its_progress_and_own_files() {
        let picker = picker(&languages(), "de", "system");
        assert_eq!(
            picker.labels,
            [
                "System (Deutsch)",
                "Deutsch · 87 %",
                "English",
                "tlhIngan Hol (own file)"
            ]
        );
        assert_eq!(picker.prefs, ["system", "de", "en", "tlh"]);
        assert_eq!(picker.selected, 0);
    }

    #[test]
    fn the_setting_picks_its_row_else_the_language_on_screen() {
        assert_eq!(picker(&languages(), "en", "tlh").selected, 3);
        assert_eq!(picker(&languages(), "de", "DE").selected, 1);
        // A removed file: the language that took its place.
        assert_eq!(picker(&languages(), "de", "de-CH").selected, 1);
        assert_eq!(picker(&[], "en", "xx").selected, 0);
        assert_eq!(picker(&[], "en", "system").labels, ["System (en)"]);
    }

    #[test]
    fn only_an_own_file_on_screen_can_be_removed() {
        let languages = languages();
        assert_eq!(
            removable(&languages, "tlh").map(|l| l.code.as_str()),
            Some("tlh")
        );
        assert!(removable(&languages, "de").is_none());
    }
}
