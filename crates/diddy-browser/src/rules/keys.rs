//! Which action a key does, apart from what text fields do themselves (Enter
//! sends, Shift+Enter breaks the line).

/// An action of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// To the room search.
    Search,
    /// To the room below, above, or the next one with something unread.
    NextRoom,
    PreviousRoom,
    NextUnreadRoom,
    PreviousUnreadRoom,
}

/// Diddy's shortcuts that make sense with one window in a browser tab, as
/// GPUI writes keystrokes. `mac` is the computer the browser runs on.
pub fn bindings(mac: bool) -> [(&'static str, Action); 5] {
    let search = if mac { "cmd-k" } else { "ctrl-k" };
    [
        (search, Action::Search),
        ("alt-down", Action::NextRoom),
        ("alt-up", Action::PreviousRoom),
        ("alt-shift-down", Action::NextUnreadRoom),
        ("alt-shift-up", Action::PreviousUnreadRoom),
    ]
}

/// What Enter in the composer sends: nothing for a draft of spaces and line
/// breaks only.
pub fn outgoing(draft: &str) -> Option<String> {
    let text = draft.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_is_on_the_platform_key() {
        assert_eq!(bindings(true)[0].0, "cmd-k");
        assert_eq!(bindings(false)[0].0, "ctrl-k");
    }

    #[test]
    fn an_empty_draft_sends_nothing() {
        assert_eq!(outgoing(" \n "), None);
        assert_eq!(outgoing("  hi\nthere \n"), Some("hi\nthere".into()));
    }
}
