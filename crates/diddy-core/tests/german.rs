//! Texts worded in diddy-core follow the interface language (#814). A test
//! binary of its own: the language is the whole process's, and the unit tests
//! next to the code expect English.

use diddy_core::retention::lifetime_label;
use diddy_core::state_text::{StateContent, StateKind, StateSentence, StateSpan};

#[test]
fn state_lines_are_worded_in_the_language_on_screen() {
    // Built before the language is picked, as rows already loaded are when
    // the user switches in the settings.
    let joined = StateContent {
        kind: StateKind::CallJoined,
        sentence: StateSentence::JoinedCall {
            name: "{{name}}".into(),
        },
    };
    let invited = StateContent {
        kind: StateKind::Invite,
        sentence: StateSentence::Invited {
            actor: "Ava".into(),
            target: "{{actor}}".into(),
        },
    };
    assert_eq!(invited.to_plain(), "Ava invited {{actor}}");

    assert_eq!(diddy_i18n::select("de"), "de");
    assert_eq!(
        joined.spans(),
        [
            StateSpan::Name("{{name}}".into()),
            StateSpan::Text(" ist dem Anruf beigetreten".into()),
        ]
    );
    assert_eq!(
        invited.spans(),
        [
            StateSpan::Name("Ava".into()),
            StateSpan::Text(" hat ".into()),
            StateSpan::Name("{{actor}}".into()),
            StateSpan::Text(" eingeladen".into()),
        ]
    );
    assert_eq!(lifetime_label(86_400_000), "1 Tag");
    assert_eq!(lifetime_label(30 * 86_400_000), "30 Tage");
}
