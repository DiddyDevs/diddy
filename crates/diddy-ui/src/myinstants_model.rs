use std::collections::HashSet;

use diddy_core::myinstants::Sound;

pub const TITLE: &str = diddy_i18n::t_mark!("Import from MyInstants");
pub const PLACEHOLDER: &str = diddy_i18n::t_mark!("Search term or MyInstants link");
pub const NOTE: &str = diddy_i18n::t_mark!(
    "Sounds are uploaded by MyInstants users. Only import what you may use. Clips are limited to 20 seconds."
);
pub const NO_INPUT: &str = diddy_i18n::t_mark!("Enter a search term or a MyInstants link.");
pub const NOTHING_FOUND: &str = diddy_i18n::t_mark!("Nothing found.");

/// How many further result pages "Import all" loads at most.
pub const MAX_PAGES_FOR_ALL: usize = 15;

/// "2 selected · 36 shown · more available"
pub fn selection_line(selected: usize, shown: usize, more: bool) -> String {
    if more {
        diddy_i18n::t!(
            "{{selected}} selected · {{shown}} shown · more available",
            selected = selected,
            shown = shown
        )
    } else {
        diddy_i18n::t!(
            "{{selected}} selected · {{shown}} shown",
            selected = selected,
            shown = shown
        )
    }
}

pub fn import_selected_label(selected: usize) -> String {
    diddy_i18n::t!("Import selected ({{count}})", count = selected)
}

/// With further pages the number of results is not known.
pub fn import_all_label(shown: usize, more: bool) -> String {
    if more {
        diddy_i18n::t!("Import all results").to_owned()
    } else {
        diddy_i18n::t!("Import all ({{count}})", count = shown)
    }
}

pub fn loading_line(found: usize) -> String {
    diddy_i18n::t!("Loading results … ({{count}})", count = found)
}

/// `number` counts from 1.
pub fn importing_line(number: usize, count: usize) -> String {
    diddy_i18n::t!(
        "Importing {{number}} of {{count}} …",
        number = number,
        count = count
    )
}

pub fn preview_label(name: &str, playing: bool) -> String {
    if playing {
        diddy_i18n::t!("Stop preview of {{name}}", name = name)
    } else {
        diddy_i18n::t!("Preview {{name}}", name = name)
    }
}

pub fn preview_failed(reason: &str) -> String {
    diddy_i18n::t!("Preview failed: {{reason}}", reason = reason)
}

/// What an import did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Tally {
    pub added: usize,
    pub existing: usize,
    pub failed: usize,
}

impl Tally {
    /// "Done: 2 added, 1 already there."
    pub fn summary(self, stopped: bool) -> String {
        let start = if stopped {
            diddy_i18n::t!("Stopped")
        } else {
            diddy_i18n::t!("Done")
        };
        match (self.existing > 0, self.failed > 0) {
            (true, true) => diddy_i18n::t!(
                "{{start}}: {{added}} added, {{existing}} already there, {{failed}} failed (not loadable).",
                start = start,
                added = self.added,
                existing = self.existing,
                failed = self.failed
            ),
            (true, false) => diddy_i18n::t!(
                "{{start}}: {{added}} added, {{existing}} already there.",
                start = start,
                added = self.added,
                existing = self.existing
            ),
            (false, true) => diddy_i18n::t!(
                "{{start}}: {{added}} added, {{failed}} failed (not loadable).",
                start = start,
                added = self.added,
                failed = self.failed
            ),
            (false, false) => diddy_i18n::t!(
                "{{start}}: {{added}} added.",
                start = start,
                added = self.added
            ),
        }
    }
}

/// Whether every result is selected, so the button says "Select none".
pub fn all_selected(results: &[Sound], selected: &HashSet<String>) -> bool {
    !results.is_empty() && results.iter().all(|sound| selected.contains(&sound.path))
}

/// The selected results in the order they are shown.
pub fn selected_sounds(results: &[Sound], selected: &HashSet<String>) -> Vec<Sound> {
    results
        .iter()
        .filter(|sound| selected.contains(&sound.path))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(path: &str) -> Sound {
        Sound {
            path: path.into(),
            name: path.into(),
        }
    }

    #[test]
    fn the_lines_follow_the_previous_client() {
        assert_eq!(selection_line(0, 36, false), "0 selected · 36 shown");
        assert_eq!(
            selection_line(2, 36, true),
            "2 selected · 36 shown · more available"
        );
        assert_eq!(import_selected_label(3), "Import selected (3)");
        assert_eq!(import_all_label(36, true), "Import all results");
        assert_eq!(import_all_label(7, false), "Import all (7)");
        assert_eq!(importing_line(1, 5), "Importing 1 of 5 …");
        assert_eq!(loading_line(72), "Loading results … (72)");
        assert_eq!(preview_label("Bell", false), "Preview Bell");
        assert_eq!(preview_label("Bell", true), "Stop preview of Bell");
    }

    #[test]
    fn the_summary_names_only_what_happened() {
        let mut tally = Tally {
            added: 2,
            ..Tally::default()
        };
        assert_eq!(tally.summary(false), "Done: 2 added.");
        tally.existing = 1;
        tally.failed = 3;
        assert_eq!(
            tally.summary(true),
            "Stopped: 2 added, 1 already there, 3 failed (not loadable)."
        );
    }

    #[test]
    fn the_selection_keeps_the_order_of_the_results() {
        let results = [sound("a"), sound("b"), sound("c")];
        let mut selected = HashSet::from(["c".to_owned(), "a".to_owned()]);
        assert!(!all_selected(&results, &selected));
        assert_eq!(
            selected_sounds(&results, &selected),
            [sound("a"), sound("c")]
        );
        selected.insert("b".into());
        assert!(all_selected(&results, &selected));
        assert!(!all_selected(&[], &selected));
    }
}
