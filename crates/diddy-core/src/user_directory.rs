//! The suggestions of the invite dialog: people of the homeserver's user
//! directory that match what was typed.

/// How many suggestions are asked for.
pub const SUGGESTIONS: u64 = 8;
/// The longest search term sent.
const MAX_TERM_CHARS: usize = 100;

/// A person of the user directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserSuggestion {
    pub user_id: String,
    pub display_name: Option<String>,
    /// MXC URI of the profile picture.
    pub avatar_url: Option<String>,
}

impl UserSuggestion {
    /// What the list shows: the name, or the part of the ID before the colon.
    pub fn name(&self) -> &str {
        self.display_name.as_deref().unwrap_or_else(|| {
            self.user_id
                .trim_start_matches('@')
                .split(':')
                .next()
                .unwrap_or("")
        })
    }
}

/// The text to search for what has been typed into the "User ID" field, or
/// `None` when it is too little to ask the server about: without surrounding
/// spaces and a leading `@`, and cut to a sensible length.
pub fn search_term(typed: &str) -> Option<String> {
    let term: String = typed
        .trim()
        .trim_start_matches('@')
        .chars()
        .take(MAX_TERM_CHARS)
        .collect();
    let term = term.trim().to_owned();
    (!term.is_empty()).then_some(term)
}

/// The suggestions to show for what is typed: not the person whose full ID
/// has just been typed or picked, as there is nothing left to suggest.
pub fn visible_suggestions(typed: &str, found: Vec<UserSuggestion>) -> Vec<UserSuggestion> {
    let typed = typed.trim();
    found
        .into_iter()
        .filter(|user| !user.user_id.eq_ignore_ascii_case(typed))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_becomes_a_search_term() {
        assert_eq!(search_term("  @ali "), Some("ali".into()));
        assert_eq!(
            search_term("alice:example.org"),
            Some("alice:example.org".into())
        );
        assert_eq!(search_term(""), None);
        assert_eq!(search_term("  "), None);
        assert_eq!(search_term("@"), None);
        assert_eq!(search_term(&"x".repeat(500)).unwrap().chars().count(), 100);
    }

    #[test]
    fn a_suggestion_is_named_by_its_name_or_its_id() {
        let named = UserSuggestion {
            user_id: "@alice:example.org".into(),
            display_name: Some("Alice A.".into()),
            avatar_url: None,
        };
        assert_eq!(named.name(), "Alice A.");
        let bare = UserSuggestion {
            display_name: None,
            ..named
        };
        assert_eq!(bare.name(), "alice");
    }

    #[test]
    fn a_chosen_person_is_not_suggested_again() {
        let person = |id: &str| UserSuggestion {
            user_id: id.into(),
            display_name: None,
            avatar_url: None,
        };
        let found = vec![person("@alice:example.org"), person("@alina:example.org")];
        let shown = visible_suggestions(" @ALICE:example.org ", found.clone());
        assert_eq!(shown, [person("@alina:example.org")]);
        assert_eq!(visible_suggestions("ali", found.clone()), found);
    }
}
