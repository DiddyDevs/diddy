//! Wording and selection of the MyInstants import, with the previous client's
//! texts (`call.myInstantsImport.*`).

use std::collections::HashSet;

use diddy_core::myinstants::Sound;

pub const TITLE: &str = "Import from MyInstants";
pub const PLACEHOLDER: &str = "Search term or MyInstants link";
pub const NOTE: &str = "Sounds are uploaded by MyInstants users. Only import what you may use. \
                        Clips are limited to 20 seconds.";
pub const NO_INPUT: &str = "Enter a search term or a MyInstants link.";
pub const NOTHING_FOUND: &str = "Nothing found.";

/// How many further result pages "Import all" loads at most.
pub const MAX_PAGES_FOR_ALL: usize = 15;

/// "2 selected · 36 shown · more available"
pub fn selection_line(selected: usize, shown: usize, more: bool) -> String {
    let more = if more { " · more available" } else { "" };
    format!("{selected} selected · {shown} shown{more}")
}

pub fn import_selected_label(selected: usize) -> String {
    format!("Import selected ({selected})")
}

/// With further pages the number of results is not known.
pub fn import_all_label(shown: usize, more: bool) -> String {
    if more {
        "Import all results".to_owned()
    } else {
        format!("Import all ({shown})")
    }
}

pub fn loading_line(found: usize) -> String {
    format!("Loading results … ({found})")
}

/// `number` counts from 1.
pub fn importing_line(number: usize, count: usize) -> String {
    format!("Importing {number} of {count} …")
}

pub fn preview_label(name: &str, playing: bool) -> String {
    if playing {
        format!("Stop preview of {name}")
    } else {
        format!("Preview {name}")
    }
}

pub fn preview_failed(reason: &str) -> String {
    format!("Preview failed: {reason}")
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
        let mut parts = vec![format!("{} added", self.added)];
        if self.existing > 0 {
            parts.push(format!("{} already there", self.existing));
        }
        if self.failed > 0 {
            parts.push(format!("{} failed (not loadable)", self.failed));
        }
        let start = if stopped { "Stopped" } else { "Done" };
        format!("{start}: {}.", parts.join(", "))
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
