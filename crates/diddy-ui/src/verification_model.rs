//! What the device verification dialog shows for each state of a flow: titles,
//! wording and the way forward after it ends. Pure, so the rules are tested
//! without a homeserver; `views/security.rs` only draws them.

use diddy_core::{CancelKind, RecoveryStatus, VerificationFlow, VerificationStage};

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
            Self::TryAgain => "Try again",
            Self::UseRecoveryKey => "Use recovery key",
            Self::Close => "Close",
        }
    }
}

/// The headline of a flow that ended early, saying what happened in a few
/// words; the reason below it says what that means.
pub fn cancel_title(kind: CancelKind, by_us: bool) -> &'static str {
    match kind {
        CancelKind::Mismatch => "The emojis did not match",
        CancelKind::Timeout => "The request timed out",
        CancelKind::KeyMismatch => "The keys did not match",
        CancelKind::User if by_us => "Verification cancelled",
        CancelKind::User => "Cancelled on the other device",
        CancelKind::AcceptedElsewhere => "Answered on another session",
        CancelKind::Other => "Verification stopped",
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
            flow_id: "flow".into(),
            other_user_id: "@me:example.org".into(),
            other_device: Some("Phone (ABC)".into()),
            is_self_verification,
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
