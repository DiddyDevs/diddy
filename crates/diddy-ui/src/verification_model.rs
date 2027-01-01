//! What the device verification dialog shows for each state of a flow: titles,
//! wording and the way forward after it ends. Pure, so the rules are tested
//! without a homeserver; `views/security.rs` only draws them.

use diddy_core::{CancelKind, RecoveryStatus, VerificationFlow, VerificationStage};

/// The three steps the dialog shows above every screen of a flow.
pub const STEPS: [&str; 3] = [
    diddy_i18n::t_mark!("Connect"),
    diddy_i18n::t_mark!("Compare"),
    diddy_i18n::t_mark!("Done"),
];

/// Which of [`STEPS`] a stage belongs to (0-based); `None` once it failed,
/// where the progress no longer means anything.
pub fn flow_step(stage: &VerificationStage) -> Option<usize> {
    match stage {
        VerificationStage::Incoming
        | VerificationStage::Requested
        | VerificationStage::Ready { .. } => Some(0),
        VerificationStage::QrScanned
        | VerificationStage::EmojiWaiting
        | VerificationStage::Emoji { .. }
        | VerificationStage::Confirming => Some(1),
        VerificationStage::Done => Some(2),
        VerificationStage::Cancelled { .. } => None,
    }
}

/// What the flow is about, from this session's point of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowSubject {
    /// This session gets verified by another one of the account.
    ThisSession,
    /// This session vouches for another session of the account.
    OtherSession,
    /// Verifying another user.
    OtherUser,
}

/// Self-verification goes both ways; it is about this session if this one
/// needed it when the flow began.
pub fn flow_subject(flow: &VerificationFlow) -> FlowSubject {
    if !flow.is_self_verification {
        FlowSubject::OtherUser
    } else if flow.for_this_session {
        FlowSubject::ThisSession
    } else {
        FlowSubject::OtherSession
    }
}

/// The dialog's title.
pub fn flow_title(subject: FlowSubject) -> &'static str {
    match subject {
        FlowSubject::ThisSession => diddy_i18n::t!("Verify this session"),
        FlowSubject::OtherSession => diddy_i18n::t!("Verify your other session"),
        FlowSubject::OtherUser => diddy_i18n::t!("Verify user"),
    }
}

/// How the other side is named in the text: the session's name and id, or
/// the user id.
pub fn other_party(flow: &VerificationFlow) -> String {
    if flow.is_self_verification {
        flow.other_device
            .clone()
            .unwrap_or_else(|| diddy_i18n::t!("your other session").to_owned())
    } else {
        flow.id.other_user_id.clone()
    }
}

/// The words of one screen of a flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowText {
    /// What is going on and what to do, naming the other side.
    pub lead: String,
    /// Shown next to a spinner while waiting for the other side.
    pub waiting: Option<String>,
    /// A smaller line under the rest, such as how long a request lasts.
    pub note: Option<&'static str>,
}

/// The text of each screen except a failure, which [`cancel_title`] and the
/// reason from the core describe.
///
/// `this_session_verified` is the state now: after a success it takes a moment
/// until the signatures have arrived.
pub fn flow_text(flow: &VerificationFlow, this_session_verified: bool) -> FlowText {
    let subject = flow_subject(flow);
    let other = other_party(flow);
    let text = |lead: String| FlowText {
        lead,
        waiting: None,
        note: None,
    };
    match &flow.stage {
        VerificationStage::Incoming => FlowText {
            lead: match subject {
                FlowSubject::OtherUser => diddy_i18n::t!(
                    "{{other}} wants to verify with you. Accept if you are in touch with them right now, so you can compare emojis together.",
                    other = other
                ),
                _ => diddy_i18n::t!(
                    "{{other}} asked to verify. Only accept if you just started this on that session yourself.",
                    other = other
                ),
            },
            waiting: None,
            note: Some(diddy_i18n::t!("If you did not ask for this, decline.")),
        },
        VerificationStage::Requested if subject == FlowSubject::OtherUser => FlowText {
            lead: diddy_i18n::t!(
                "Ask {{other}} to accept the request in your direct chat. Compare the emojis over a call or in person, not in this chat.",
                other = other
            ),
            waiting: Some(diddy_i18n::t!("Waiting for {{other}}…", other = other)),
            note: Some(diddy_i18n::t!("The request expires after 10 minutes.")),
        },
        VerificationStage::Requested => FlowText {
            lead: if subject == FlowSubject::OtherSession {
                diddy_i18n::t!("Open Diddy or Element on the device you selected and accept the request there.")
                    .to_owned()
            } else {
                diddy_i18n::t!(
                    "Open Diddy or Element on another session that is already verified, such as your phone, and accept the request there."
                )
                .to_owned()
            },
            waiting: Some(diddy_i18n::t!("Waiting for your other session…").to_owned()),
            note: Some(diddy_i18n::t!("The request expires after 10 minutes.")),
        },
        VerificationStage::Ready { qr: Some(_), .. } => text(diddy_i18n::t!(
            "Scan this code with {{other}}. Diddy cannot scan codes, so if {{other}} cannot either, compare emojis instead.",
            other = other
        )),
        VerificationStage::Ready { qr: None, .. } => text(diddy_i18n::t!(
            "Connected to {{other}}. Compare a short row of emojis on both screens to finish.",
            other = other
        )),
        VerificationStage::QrScanned => text(diddy_i18n::t!(
            "{{other}} scanned the code. Confirm only if it shows that the verification worked.",
            other = other
        )),
        VerificationStage::EmojiWaiting => FlowText {
            lead: diddy_i18n::t!("Getting the emojis from {{other}}.", other = other),
            waiting: Some(diddy_i18n::t!("Exchanging keys…").to_owned()),
            note: None,
        },
        VerificationStage::Emoji { emojis, .. } => FlowText {
            lead: if emojis.is_empty() {
                diddy_i18n::t!(
                    "Check that {{other}} shows the same three numbers, in the same order.",
                    other = other
                )
            } else {
                diddy_i18n::t!(
                    "Check that {{other}} shows the same emojis, in the same order.",
                    other = other
                )
            },
            waiting: None,
            note: Some(if subject == FlowSubject::OtherUser {
                diddy_i18n::t!(
                    "Compare over a call or in person, not in this chat. Only confirm if they are exactly the same. If anything differs, someone may be listening in."
                )
            } else {
                diddy_i18n::t!(
                    "Only confirm if they are exactly the same. If anything differs, someone may be listening in."
                )
            }),
        },
        VerificationStage::Confirming => FlowText {
            lead: diddy_i18n::t!(
                "You confirmed the match. {{other}} has to confirm it too.",
                other = other
            ),
            waiting: Some(diddy_i18n::t!("Waiting for {{other}}…", other = other)),
            note: None,
        },
        VerificationStage::Done => text(match subject {
            FlowSubject::ThisSession if this_session_verified => {
                diddy_i18n::t!("This session is verified now.").to_owned()
            }
            FlowSubject::ThisSession => diddy_i18n::t!("The comparison succeeded. Check Settings > Devices for this session’s verification status as the signing keys arrive.").to_owned(),
            FlowSubject::OtherSession => {
                diddy_i18n::t!("{{other}} is verified now.", other = other)
            }
            FlowSubject::OtherUser => diddy_i18n::t!("You verified {{other}}.", other = other),
        }),
        VerificationStage::Cancelled { reason, .. } => text(reason.clone()),
    }
}

/// A way forward after a verification ended without success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureAction {
    /// Ask the other sessions again.
    TryAgain,
    /// Verify with the recovery key or passphrase instead.
    UseRecoveryKey,
    Close,
}

impl FailureAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::TryAgain => diddy_i18n::t!("Try again"),
            Self::UseRecoveryKey => diddy_i18n::t!("Use recovery key"),
            Self::Close => diddy_i18n::t!("Close"),
        }
    }
}

/// The headline of a flow that ended early, saying what happened in a few
/// words; the reason below it says what that means.
pub fn cancel_title(kind: CancelKind, by_us: bool) -> &'static str {
    match kind {
        CancelKind::Mismatch => diddy_i18n::t!("The emojis did not match"),
        CancelKind::Timeout => diddy_i18n::t!("The request timed out"),
        CancelKind::KeyMismatch => diddy_i18n::t!("The keys did not match"),
        CancelKind::User if by_us => diddy_i18n::t!("Verification cancelled"),
        CancelKind::User => diddy_i18n::t!("Cancelled on the other device"),
        CancelKind::AcceptedElsewhere => diddy_i18n::t!("Answered on another session"),
        CancelKind::Other => diddy_i18n::t!("Verification stopped"),
    }
}

/// The buttons under a failed flow, the suggested one first and Close last.
///
/// Only this session's own verification can be started again from here, and
/// only while it still needs it. The recovery key is offered whenever the
/// account has one, since it works without the other device.
pub fn failure_actions(
    flow: &VerificationFlow,
    this_session_unverified: bool,
    recovery: RecoveryStatus,
) -> Vec<FailureAction> {
    let VerificationStage::Cancelled { kind, .. } = &flow.stage else {
        return vec![FailureAction::Close];
    };
    let mut actions = Vec::new();
    if flow.is_self_verification && this_session_unverified {
        let has_recovery = matches!(
            recovery,
            RecoveryStatus::Enabled | RecoveryStatus::Incomplete
        );
        // After a mismatch the safer way is the key, so it comes first.
        if *kind == CancelKind::Mismatch && has_recovery {
            actions.push(FailureAction::UseRecoveryKey);
            actions.push(FailureAction::TryAgain);
        } else {
            actions.push(FailureAction::TryAgain);
            if has_recovery {
                actions.push(FailureAction::UseRecoveryKey);
            }
        }
    }
    actions.push(FailureAction::Close);
    actions
}

#[cfg(test)]
mod tests {
    use super::FailureAction::*;
    use super::*;

    fn flow(is_self_verification: bool, kind: CancelKind) -> VerificationFlow {
        VerificationFlow {
            id: diddy_core::VerificationId {
                flow_id: "flow".into(),
                other_user_id: "@me:example.org".into(),
                generation: 1,
            },
            other_device: Some("Phone (ABC)".into()),
            is_self_verification,
            for_this_session: is_self_verification,
            we_started: true,
            stage: VerificationStage::Cancelled {
                reason: String::new(),
                by_us: true,
                kind,
            },
        }
    }

    #[test]
    fn an_unverified_session_can_try_again_or_use_the_key() {
        assert_eq!(
            failure_actions(
                &flow(true, CancelKind::Timeout),
                true,
                RecoveryStatus::Incomplete
            ),
            vec![TryAgain, UseRecoveryKey, Close]
        );
        assert_eq!(
            failure_actions(
                &flow(true, CancelKind::Timeout),
                true,
                RecoveryStatus::Disabled
            ),
            vec![TryAgain, Close]
        );
    }

    #[test]
    fn after_a_mismatch_the_key_comes_first() {
        assert_eq!(
            failure_actions(
                &flow(true, CancelKind::Mismatch),
                true,
                RecoveryStatus::Incomplete
            ),
            vec![UseRecoveryKey, TryAgain, Close]
        );
        assert_eq!(
            failure_actions(
                &flow(true, CancelKind::Mismatch),
                true,
                RecoveryStatus::Unknown
            ),
            vec![TryAgain, Close]
        );
    }

    #[test]
    fn nothing_to_retry_from_here_otherwise() {
        // Verifying another user, or this session is verified already (it
        // was verifying one of the other sessions).
        assert_eq!(
            failure_actions(
                &flow(false, CancelKind::Timeout),
                true,
                RecoveryStatus::Enabled
            ),
            vec![Close]
        );
        assert_eq!(
            failure_actions(
                &flow(true, CancelKind::Timeout),
                false,
                RecoveryStatus::Enabled
            ),
            vec![Close]
        );
        let mut done = flow(true, CancelKind::User);
        done.stage = VerificationStage::Done;
        assert_eq!(
            failure_actions(&done, true, RecoveryStatus::Enabled),
            vec![Close]
        );
    }

    fn at(stage: VerificationStage, is_self_verification: bool) -> VerificationFlow {
        VerificationFlow {
            stage,
            ..flow(is_self_verification, CancelKind::User)
        }
    }

    /// A flow in which this session verifies another one of the account.
    fn vouching(stage: VerificationStage) -> VerificationFlow {
        VerificationFlow {
            for_this_session: false,
            ..at(stage, true)
        }
    }

    #[test]
    fn steps_follow_the_stage() {
        assert_eq!(flow_step(&VerificationStage::Requested), Some(0));
        assert_eq!(flow_step(&VerificationStage::Incoming), Some(0));
        assert_eq!(
            flow_step(&VerificationStage::Ready {
                qr: None,
                emoji_available: true
            }),
            Some(0)
        );
        assert_eq!(flow_step(&VerificationStage::EmojiWaiting), Some(1));
        assert_eq!(flow_step(&VerificationStage::QrScanned), Some(1));
        assert_eq!(flow_step(&VerificationStage::Confirming), Some(1));
        assert_eq!(flow_step(&VerificationStage::Done), Some(2));
        assert_eq!(flow_step(&flow(true, CancelKind::Timeout).stage), None);
    }

    #[test]
    fn the_subject_decides_the_title() {
        let own = at(VerificationStage::Requested, true);
        let user = at(VerificationStage::Requested, false);
        assert_eq!(flow_subject(&own), FlowSubject::ThisSession);
        assert_eq!(
            flow_subject(&vouching(VerificationStage::Requested)),
            FlowSubject::OtherSession
        );
        assert_eq!(flow_subject(&user), FlowSubject::OtherUser);
        assert_eq!(flow_title(FlowSubject::ThisSession), "Verify this session");
        assert_eq!(
            flow_title(FlowSubject::OtherSession),
            "Verify your other session"
        );
    }

    #[test]
    fn text_names_the_other_side() {
        let mut own = vouching(VerificationStage::Incoming);
        let text = flow_text(&own, true);
        assert!(text.lead.starts_with("Phone (ABC) asked to verify"));
        assert!(text.note.is_some());
        own.other_device = None;
        assert_eq!(other_party(&own), "your other session");

        let user = at(VerificationStage::Incoming, false);
        assert!(
            flow_text(&user, true)
                .lead
                .starts_with("@me:example.org wants to verify with you")
        );
    }

    #[test]
    fn waiting_screens_say_what_they_wait_for() {
        let requested = flow_text(&at(VerificationStage::Requested, true), false);
        assert!(requested.waiting.is_some());
        let invited = flow_text(&vouching(VerificationStage::Requested), true);
        assert!(invited.lead.contains("device you selected"));
        assert_eq!(
            requested.note,
            Some("The request expires after 10 minutes.")
        );
        let confirming = flow_text(&at(VerificationStage::Confirming, true), false);
        assert_eq!(
            confirming.waiting.as_deref(),
            Some("Waiting for Phone (ABC)\u{2026}")
        );
    }

    #[test]
    fn the_comparison_asks_for_emojis_or_numbers() {
        let emojis = VerificationStage::Emoji {
            emojis: vec![diddy_core::EmojiEntry {
                symbol: "🐶".into(),
                name: "Dog".into(),
            }],
            decimals: (1, 2, 3),
        };
        let numbers = VerificationStage::Emoji {
            emojis: Vec::new(),
            decimals: (1, 2, 3),
        };
        assert!(
            flow_text(&at(emojis, true), false)
                .lead
                .contains("same emojis")
        );
        assert!(
            flow_text(&at(numbers, true), false)
                .lead
                .contains("same three numbers")
        );
    }

    #[test]
    fn success_says_what_changed() {
        let done = at(VerificationStage::Done, true);
        assert!(
            flow_text(&done, false)
                .lead
                .starts_with("The comparison succeeded")
        );
        // This session counts as verified by now, and it was what the flow was about.
        assert_eq!(flow_title(flow_subject(&done)), "Verify this session");
        assert_eq!(flow_text(&done, true).lead, "This session is verified now.");
        assert_eq!(
            flow_text(&vouching(VerificationStage::Done), true).lead,
            "Phone (ABC) is verified now."
        );
    }

    #[test]
    fn no_text_of_a_flow_with_a_person_speaks_of_sessions_of_ones_own() {
        let qr = diddy_core::QrImage::from_modules(1, vec![true]);
        assert!(qr.is_some());
        let stages = [
            VerificationStage::Incoming,
            VerificationStage::Requested,
            VerificationStage::Ready {
                qr,
                emoji_available: true,
            },
            VerificationStage::Ready {
                qr: None,
                emoji_available: true,
            },
            VerificationStage::QrScanned,
            VerificationStage::EmojiWaiting,
            VerificationStage::Emoji {
                emojis: Vec::new(),
                decimals: (1, 2, 3),
            },
            VerificationStage::Confirming,
            VerificationStage::Done,
        ];
        for stage in stages {
            let text = flow_text(&at(stage, false), true);
            let words = format!(
                "{} {} {}",
                text.lead,
                text.waiting.unwrap_or_default(),
                text.note.unwrap_or_default()
            );
            for own in ["session", "your device", "This computer"] {
                assert!(!words.contains(own), "{words}");
            }
        }
        let asked = flow_text(&at(VerificationStage::Requested, false), true);
        assert!(asked.lead.contains("in your direct chat"));
        assert_eq!(
            asked.waiting.as_deref(),
            Some("Waiting for @me:example.org\u{2026}")
        );
    }

    #[test]
    fn titles_say_what_happened() {
        assert_eq!(
            cancel_title(CancelKind::Mismatch, true),
            "The emojis did not match"
        );
        assert_eq!(
            cancel_title(CancelKind::Timeout, true),
            "The request timed out"
        );
        assert_eq!(
            cancel_title(CancelKind::User, false),
            "Cancelled on the other device"
        );
        assert_eq!(
            cancel_title(CancelKind::User, true),
            "Verification cancelled"
        );
        assert_eq!(
            cancel_title(CancelKind::Other, false),
            "Verification stopped"
        );
        assert_eq!(FailureAction::UseRecoveryKey.label(), "Use recovery key");
    }
}
