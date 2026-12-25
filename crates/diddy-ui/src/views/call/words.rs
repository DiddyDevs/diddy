//! What the call view says: who is in a call, and what went wrong with one.

use diddy_core::{CallBlock, CallEndReason, CallFailure};

use crate::call_state::{end_text, failure_text};

/// "Mia Chen and Noah are in the call". `names` are the first people of
/// `total`; nothing for an empty call.
pub fn people_line(names: &[String], total: usize) -> Option<String> {
    let name = |index: usize| names.get(index).map_or("", String::as_str);
    Some(match total {
        0 => return None,
        1 => diddy_i18n::t!("{{name}} is in the call", name = name(0)),
        2 => diddy_i18n::t!(
            "{{first}} and {{second}} are in the call",
            first = name(0),
            second = name(1)
        ),
        _ => diddy_i18n::tn!(
            "{{first}}, {{second}} and {{count}} other are in the call",
            "{{first}}, {{second}} and {{count}} others are in the call",
            total - 2,
            first = name(0),
            second = name(1)
        ),
    })
}

/// The same for a strip, which has room for one name.
pub fn in_call_line(name: &str, total: usize) -> String {
    if total == 1 {
        diddy_i18n::t!("{{name}} is in a call", name = name)
    } else {
        diddy_i18n::tn!(
            "{{count}} person is in a call",
            "{{count}} people are in a call",
            total
        )
    }
}

/// How many people `users` are: somebody with two devices counts once.
pub fn people_count<'a>(users: impl Iterator<Item = &'a str>) -> String {
    let people = users.collect::<std::collections::HashSet<_>>().len();
    diddy_i18n::tn!("{{count}} person", "{{count}} people", people)
}

/// A call that cannot be joined or broke: what happened, what to do, and what
/// the server said, for whoever looks into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub title: String,
    pub text: String,
    pub detail: Option<String>,
    /// Trying again can help.
    pub again: bool,
}

fn problem(title: &str, text: impl Into<String>) -> Problem {
    Problem {
        title: title.to_owned(),
        text: text.into(),
        detail: None,
        again: true,
    }
}

fn no_call_service() -> Problem {
    problem(
        diddy_i18n::t!("Calls are not set up on your server"),
        diddy_i18n::t!(
            "Your homeserver has no call service (LiveKit), so nobody can call from it yet. Ask its admin to add one."
        ),
    )
}

/// Why the call was not joined. `message` is the whole error as text.
pub fn join_problem(failure: Option<&CallFailure>, message: &str) -> Problem {
    use CallFailure as F;
    match failure {
        Some(F::NoCallService) => no_call_service(),
        Some(failure @ F::Unsupported) => Problem {
            again: false,
            ..problem(
                diddy_i18n::t!("Calls are not available"),
                failure_text(failure),
            )
        },
        Some(F::Denied(block)) => blocked_problem(*block),
        Some(F::JoinFailed(reason) | F::RoomStateUnreadable(reason)) => Problem {
            detail: Some(reason.clone()),
            ..problem(
                diddy_i18n::t!("Could not join the call"),
                diddy_i18n::t!(
                    "Check your internet connection and try again. If it keeps failing, the call server may be down."
                ),
            )
        },
        _ => problem(diddy_i18n::t!("Could not join the call"), message),
    }
}

fn blocked_problem(block: CallBlock) -> Problem {
    Problem {
        again: false,
        ..problem(
            match block {
                CallBlock::Start => diddy_i18n::t!("You cannot start calls here"),
                CallBlock::Join => diddy_i18n::t!("You cannot join calls here"),
            },
            diddy_i18n::t!(
                "Your role in this room does not allow it. An admin can let everybody call in the room settings."
            ),
        )
    }
}

/// Why our call ended.
pub fn end_problem(reason: CallEndReason) -> Problem {
    use CallEndReason as R;
    match reason {
        R::Unsupported => no_call_service(),
        R::ConnectionLost => problem(
            diddy_i18n::t!("The connection was lost"),
            diddy_i18n::t!(
                "Your network or the call server dropped out. Join again once you are back online."
            ),
        ),
        R::Unreachable => problem(
            diddy_i18n::t!("The call server cannot be reached"),
            diddy_i18n::t!(
                "Check your internet connection and try again. A firewall or VPN can block calls too."
            ),
        ),
        R::Refused => problem(
            diddy_i18n::t!("The call server did not let you in"),
            diddy_i18n::t!(
                "Try again in a moment. If it keeps happening, ask the admin of your homeserver."
            ),
        ),
        R::Over | R::EverybodyLeft | R::Declined | R::Unanswered | R::Closed | R::NotStarted => {
            problem(
                end_text(reason),
                diddy_i18n::t!("You can start or join it again at any time."),
            )
        }
    }
}

/// A tooltip that names the key as well.
pub fn with_key(label: &str, key: &str) -> String {
    format!("{label} ({key})")
}

/// A key from the settings as it is written: "ctrl+space" is "Ctrl+Space".
pub fn key_name(key: &str) -> String {
    let word = |part: &str| {
        let mut letters = part.chars();
        letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect::<String>())
            .unwrap_or_default()
    };
    key.split('+').map(word).collect::<Vec<_>>().join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_two_people_are_named() {
        let names = ["Mia", "Noah", "Zoe", "Leo"].map(str::to_owned);
        let line = |total: usize| people_line(&names[..total.min(4)], total);
        assert_eq!(line(0), None);
        assert_eq!(line(1).unwrap(), "Mia is in the call");
        assert_eq!(line(2).unwrap(), "Mia and Noah are in the call");
        assert_eq!(line(3).unwrap(), "Mia, Noah and 1 other are in the call");
        assert_eq!(line(12).unwrap(), "Mia, Noah and 10 others are in the call");
    }

    #[test]
    fn keys_are_written_with_capitals() {
        assert_eq!(key_name("ctrl+space"), "Ctrl+Space");
        assert_eq!(key_name("f8"), "F8");
        assert_eq!(key_name("+"), "+");
    }

    #[test]
    fn a_server_without_calls_says_so_in_plain_words() {
        let joining = join_problem(Some(&CallFailure::NoCallService), "raw");
        assert_eq!(joining, end_problem(CallEndReason::Unsupported));
        assert!(joining.text.contains("admin"));
        assert!(joining.again, "the admin may have added it");
    }

    #[test]
    fn what_the_server_said_is_a_detail() {
        let failure = CallFailure::JoinFailed("502 Bad Gateway".into());
        let problem = join_problem(Some(&failure), "Could not join the call: 502 Bad Gateway");
        assert_eq!(problem.detail.as_deref(), Some("502 Bad Gateway"));
        assert!(!problem.text.contains("502"));
    }

    #[test]
    fn an_unknown_error_is_shown_as_it_is() {
        let problem = join_problem(None, "the disk is full");
        assert_eq!(problem.text, "the disk is full");
    }

    #[test]
    fn trying_again_is_offered_where_it_can_help() {
        for block in [CallBlock::Start, CallBlock::Join] {
            assert!(!join_problem(Some(&CallFailure::Denied(block)), "").again);
        }
        assert!(!join_problem(Some(&CallFailure::Unsupported), "").again);
        assert!(end_problem(CallEndReason::ConnectionLost).again);
    }
}
