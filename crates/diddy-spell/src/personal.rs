//! The user's own word list ("Add to dictionary"), kept on this device as a
//! text file with one word per line.

use std::collections::BTreeSet;

/// Name of the file in Diddy's data folder.
pub const FILE_NAME: &str = "spelling-words.txt";

/// The words of a saved list; blank lines and surrounding spaces are ignored.
pub fn parse(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// The list as saved: sorted, one word per line.
pub fn serialize(words: &BTreeSet<String>) -> String {
    words.iter().map(|word| format!("{word}\n")).collect()
}

/// Adds `word`; `false` if it is empty or already there.
pub fn add(words: &mut BTreeSet<String>, word: &str) -> bool {
    let word = word.trim();
    !word.is_empty() && !word.contains(char::is_whitespace) && words.insert(word.to_string())
}

/// Whether the list accepts `word`. A word added in lower case is also right
/// capitalised or in capitals, as Hunspell treats its own entries; one added
/// with capitals must be written that way.
pub fn contains(words: &BTreeSet<String>, word: &str) -> bool {
    if words.is_empty() {
        return false;
    }
    words.contains(word) || words.contains(&word.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_sorts_and_drops_blank_lines() {
        let words = parse("  zeta\n\nalpha\r\nalpha\n");
        assert_eq!(words.iter().collect::<Vec<_>>(), ["alpha", "zeta"]);
        assert_eq!(serialize(&words), "alpha\nzeta\n");
        assert_eq!(parse(&serialize(&words)), words);
        assert_eq!(serialize(&BTreeSet::new()), "");
    }

    #[test]
    fn adding_ignores_blanks_and_repeats() {
        let mut words = BTreeSet::new();
        assert!(add(&mut words, " Diddy "));
        assert!(!add(&mut words, "Diddy"));
        assert!(!add(&mut words, "  "));
        assert!(!add(&mut words, "two words"));
        assert_eq!(words.len(), 1);
    }

    #[test]
    fn lower_case_entries_match_any_case() {
        let words = parse("synapse\nTuwunel\n");
        assert!(contains(&words, "synapse"));
        assert!(contains(&words, "Synapse"));
        assert!(contains(&words, "SYNAPSE"));
        assert!(contains(&words, "Tuwunel"));
        assert!(!contains(&words, "tuwunel"));
        assert!(!contains(&BTreeSet::new(), "anything"));
    }
}
