//! A text field for a value of the room that others may change as well: the name or the topic.

#[cfg(test)]
mod spec;

/// What a field knows of its value. The text in it belongs to the view.
#[derive(Clone, Debug, Default)]
pub(super) struct TextField {
    /// The value the field showed last, which the user's changes start from.
    shown: Option<String>,
    /// The value by now.
    now: Option<String>,
    /// What is being saved. The next value replaces it, because the server may write it
    /// differently.
    saving: Option<String>,
}

fn same(one: &str, other: &str) -> bool {
    one.trim() == other.trim()
}

impl TextField {
    /// The value is `next`, while the field holds `typed`. Returns whether the field shows it:
    /// what the user typed stays.
    pub fn receive(&mut self, typed: &str, next: &str) -> bool {
        let changed = self.now.as_deref() != Some(next);
        let sent = self.saving.take_if(|_| changed);
        let untouched = (self.now.as_deref()).is_none_or(|now| same(typed, now));
        self.now = Some(next.to_owned());
        if untouched || sent.is_some() {
            self.take_newer();
        }
        // Something else may have been typed during the save.
        untouched || sent.is_some_and(|sent| same(&sent, typed))
    }

    /// What the value was changed to since the field showed it, if saving `typed` would replace
    /// that.
    pub fn newer(&self, typed: &str) -> Option<&str> {
        let now = self.now.as_deref().filter(|_| self.saving.is_none())?;
        let unseen = (self.shown.as_deref()).is_none_or(|shown| !same(shown, now));
        (unseen && !same(typed, now)).then_some(now)
    }

    /// The field shows the value as it is now.
    pub fn take_newer(&mut self) {
        self.shown.clone_from(&self.now);
    }

    pub fn save(&mut self, typed: &str) {
        self.saving = Some(typed.to_owned());
    }

    /// The server refused the change, so what was typed stays.
    pub fn save_failed(&mut self) {
        self.saving = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_not_overwritten_by_updates() {
        let mut field = TextField::default();
        assert!(field.receive("", "Lounge"));
        assert!(field.receive("Lounge ", "Library"));
        assert!(!field.receive("Library 2", "Kitchen"));
        assert_eq!(field.newer("Library 2"), Some("Kitchen"));
        // Typed the same, or taken over.
        assert_eq!(field.newer("Kitchen "), None);
        field.take_newer();
        assert_eq!(field.newer("Library 2"), None);
    }

    #[test]
    fn a_save_shows_what_the_server_made_of_it() {
        let mut field = TextField::default();
        field.receive("", "Lounge");
        field.save("a  b");
        // Something else of the room changed.
        assert!(!field.receive("a  b", "Lounge"));
        assert!(field.receive("a  b", "a b"));
        assert_eq!(field.newer("a b"), None);

        // Typed on meanwhile.
        field.save("c");
        assert!(!field.receive("c d", "c"));
        assert_eq!(field.newer("c d"), None);

        field.save("c d");
        field.save_failed();
        assert!(!field.receive("c d", "Kitchen"));
        assert_eq!(field.newer("c d"), Some("Kitchen"));
    }
}
