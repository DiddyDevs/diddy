//! When to ask "Verify this session" by itself, and what its two ways of
//! verifying say. Pure, so the rules are tested without a homeserver;
//! `views/security.rs` only draws them.

use diddy_core::{EncryptionStatus, RecoveryStatus};

/// Whether to open the choice of how to verify on its own, right after a
/// login or a start. Asked once per session and app start, only when the
/// account has an identity this session could be verified against, and
/// never over another dialog or a verification that is under way.
pub fn should_prompt(status: &EncryptionStatus, already_asked: bool, something_open: bool) -> bool {
    !already_asked && !something_open && status.needs_verification() && status.has_identity
}

/// One of the ways to verify, as the choice sheet offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifyOption {
    pub enabled: bool,
    /// The line under its name: what it involves, or why it cannot be used.
    pub hint: &'static str,
}

/// The ways to verify this session, given what the account has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifyOptions {
    pub other_device: VerifyOption,
    pub recovery_key: VerifyOption,
    pub setup: bool,
    /// "Can't use either?" leads to resetting the identity, the last resort.
    pub offer_reset: bool,
}

pub fn verify_options(status: &EncryptionStatus) -> VerifyOptions {
    let other_device = if status.has_identity && status.other_sessions {
        VerifyOption {
            enabled: true,
            hint: "Compare emojis with a session that is already verified, such as Element on \
                   your phone.",
        }
    } else if status.recovery == RecoveryStatus::Disabled {
        VerifyOption {
            enabled: false,
            hint: if status.can_set_up_recovery() {
                "Set up recovery before verifying another device."
            } else {
                "No other verified session was found. Open a verified session and refresh. Two unverified sessions cannot verify each other."
            },
        }
    } else {
        VerifyOption {
            enabled: false,
            hint: "No other verified session was found. Two unverified sessions cannot verify each other. Unlock a session with your recovery key, then refresh.",
        }
    };
    let setup = status.can_set_up_recovery();
    let recovery_key = if setup {
        VerifyOption {
            enabled: true,
            hint: "Create a recovery key and save it somewhere safe.",
        }
    } else if status.recovery == RecoveryStatus::Disabled {
        VerifyOption {
            enabled: false,
            hint: "Recovery is not set up for this account.",
        }
    } else {
        VerifyOption {
            enabled: true,
            hint: "Enter the recovery key or passphrase you saved when you set up recovery.",
        }
    };
    VerifyOptions {
        other_device,
        recovery_key,
        setup,
        offer_reset: status.has_identity,
    }
}

/// The way out of the choice: putting it off when it came up by itself,
/// plain Close when the user opened it.
pub fn dismiss_label(prompted: bool) -> &'static str {
    if prompted { "Skip for now" } else { "Close" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::DeviceVerification;

    fn unverified() -> EncryptionStatus {
        EncryptionStatus {
            device: DeviceVerification::Unverified,
            has_identity: true,
            recovery: RecoveryStatus::Incomplete,
            other_sessions: true,
            ..Default::default()
        }
    }

    #[test]
    fn asks_once_for_an_unverified_session_of_an_existing_identity() {
        assert!(should_prompt(&unverified(), false, false));
        assert!(!should_prompt(&unverified(), true, false));
        // Not over another dialog or a running verification.
        assert!(!should_prompt(&unverified(), false, true));
    }

    #[test]
    fn stays_quiet_while_unknown_verified_or_without_identity() {
        let mut status = unverified();
        status.device = DeviceVerification::Unknown;
        assert!(!should_prompt(&status, false, false));
        status.device = DeviceVerification::Verified;
        assert!(!should_prompt(&status, false, false));
        // Nothing to verify against yet: recovery setup creates the identity.
        let mut status = unverified();
        status.has_identity = false;
        assert!(!should_prompt(&status, false, false));
    }

    #[test]
    fn options_follow_what_the_account_has() {
        let options = verify_options(&unverified());
        assert!(options.other_device.enabled);
        assert!(options.recovery_key.enabled);
        assert!(options.offer_reset);

        let mut status = unverified();
        status.other_sessions = false;
        status.recovery = RecoveryStatus::Disabled;
        let options = verify_options(&status);
        assert!(!options.other_device.enabled);
        assert!(
            options
                .other_device
                .hint
                .contains("No other verified session")
        );
        assert!(!options.recovery_key.enabled);
        assert!(options.recovery_key.hint.contains("not set up"));

        // Still being checked: let the user try the key.
        status.recovery = RecoveryStatus::Unknown;
        assert!(verify_options(&status).recovery_key.enabled);

        status.has_identity = false;
        assert!(!verify_options(&status).offer_reset);
        status.recovery = RecoveryStatus::Disabled;
        let fresh = verify_options(&status);
        assert!(fresh.setup && fresh.recovery_key.enabled);
        assert!(!fresh.other_device.enabled);
    }

    #[test]
    fn the_prompt_can_be_put_off() {
        assert_eq!(dismiss_label(true), "Skip for now");
        assert_eq!(dismiss_label(false), "Close");
    }
}
