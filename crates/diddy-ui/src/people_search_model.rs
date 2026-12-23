//! The search behind the people picker: what the user directory found for the
//! field and which row Enter picks. The field changes, the directory answers
//! late or never, and somebody is picked in between.

use diddy_core::UserSuggestion;
use diddy_core::user_directory::search_term;

#[cfg(test)]
mod spec;

#[derive(Clone, Debug, Default)]
pub struct Search {
    /// Changes with every change of the field, so only the answer to its
    /// latest text counts.
    serial: u64,
    /// What the directory found for what is in the field.
    found: Vec<UserSuggestion>,
    /// The row Enter picks.
    highlighted: Option<usize>,
}

impl Search {
    /// The field says `typed` now. Returns the ticket and the term to ask the
    /// directory with once the typing pauses.
    pub fn typed(&mut self, typed: &str) -> Option<(u64, String)> {
        self.serial += 1;
        // What was found belongs to the text that was there before.
        self.found.clear();
        self.highlighted = (!typed.trim().is_empty()).then_some(0);
        search_term(typed).map(|term| (self.serial, term))
    }

    /// Whether the question with this ticket is still the one to ask.
    pub fn current(&self, ticket: u64) -> bool {
        ticket == self.serial
    }

    /// The directory answered. Returns whether the answer counted.
    pub fn answered(&mut self, ticket: u64, found: Vec<UserSuggestion>) -> bool {
        let counts = self.current(ticket);
        if counts {
            self.found = found;
        }
        counts
    }

    pub fn found(&self) -> &[UserSuggestion] {
        &self.found
    }

    pub fn highlighted(&self) -> Option<usize> {
        self.highlighted
    }

    /// Up or Down in a list of `count` rows, going around at the ends.
    pub fn step(&mut self, down: bool, count: usize) {
        if count == 0 {
            return;
        }
        self.highlighted = Some(match (down, self.highlighted) {
            (true, None) => 0,
            (true, Some(ix)) => (ix + 1) % count,
            (false, None) => count - 1,
            (false, Some(ix)) => (ix + count - 1) % count,
        });
    }
}
