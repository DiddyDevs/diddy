//! When to ask "Verify this session" by itself, what its two ways of
//! verifying say, and when to ask for a recovery key. Pure, so the rules are
//! tested without a homeserver; the views only draw them.

use diddy_core::{DeviceVerification, EncryptionStatus, RecoveryStatus};

/// Whether to open the choice of how to verify on its own, right after a
/// login or a start. Asked once per session and app start, only when the
/// account has an identity this session could be verified against, and
/// never over another dialog or a verification that is under way. A session
/// the server does not know any more can never be verified.
pub fn should_prompt(
    status: &EncryptionStatus,
    expired: bool,
    already_asked: bool,
    something_open: bool,
) -> bool {
    !expired
        && !already_asked
        && !something_open
        && status.needs_verification()
        && status.has_identity
}

/// Whether the choice of how to verify has nothing left to do: the session was
/// verified from another one while it was open. A choice the user opened may
/// also be there for the signing keys, which a verified session can lack.
pub fn choice_is_over(status: &EncryptionStatus, prompted: bool) -> bool {
    status.device == DeviceVerification::Verified
        && (prompted || status.cross_signing.is_complete())
}

/// Whether the account keeps its message keys in a backup that nobody holds
/// the key to, as a new account does: recovery was never set up. Turning
/// recovery off on purpose turns the backup off too, which respects that
/// choice without anything to remember.
pub fn recovery_missing(status: &EncryptionStatus, expired: bool) -> bool {
    !expired && status.can_set_up_recovery() && status.backup.is_on()
}

/// What the "Welcome to Diddy" guide's step about the recovery key offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryOffer {
    Create,
    /// The account has one by now, made here or on another device. Creating
    /// one here would replace it.
    AlreadySetUp,
    /// Nothing can be said or done right now.
    Nothing,
}

pub fn recovery_offer(status: &EncryptionStatus, expired: bool) -> RecoveryOffer {
    if recovery_missing(status, expired) {
        return RecoveryOffer::Create;
    }
    match status.recovery {
        RecoveryStatus::Enabled | RecoveryStatus::Incomplete => RecoveryOffer::AlreadySetUp,
        RecoveryStatus::Unknown | RecoveryStatus::Disabled => RecoveryOffer::Nothing,
    }
}

/// What the phone's list of settings says beside "Encryption".
pub fn encryption_value(status: &EncryptionStatus, expired: bool) -> Option<&'static str> {
    match status.device {
        DeviceVerification::Verified if recovery_missing(status, expired) => {
            Some(diddy_i18n::t!("No recovery key"))
        }
        DeviceVerification::Verified => Some(diddy_i18n::t!("Verified")),
        DeviceVerification::Unverified => Some(diddy_i18n::t!("Not verified")),
        DeviceVerification::Unknown => None,
    }
}

/// One of the ways to verify, as the choice sheet offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifyOption {
    pub enabled: bool,
    /// The line under its name: what it involves, or why it cannot be used.
    pub hint: &'static str,
}

/// The way through another session. Sessions that skipped their own
/// verification are offered too: they cannot sign this one, but they can
/// answer, and which of them is verified is not always known yet.
fn other_device_option(status: &EncryptionStatus) -> VerifyOption {
    if !status.has_identity {
        return VerifyOption {
            enabled: false,
            hint: if status.can_set_up_recovery() {
                diddy_i18n::t!("Set up recovery before verifying another device.")
            } else {
                diddy_i18n::t!("Your account has no signing identity to verify against yet.")
            },
        };
    }
    if status.other_sessions {
        return VerifyOption {
            enabled: true,
            hint: diddy_i18n::t!(
                "Compare emojis with a session that is already verified, such as Element on your phone."
            ),
        };
    }
    if status.requestable_sessions > 0 {
        return VerifyOption {
            enabled: true,
            hint: diddy_i18n::t!(
                "Ask your other sessions and compare emojis. None of them is verified yet, so this only works if one of them can sign this session. Otherwise use your recovery key."
            ),
        };
    }
    VerifyOption {
        enabled: false,
        hint: match status.recovery {
            _ if status.can_set_up_recovery() => {
                diddy_i18n::t!(
                    "No other session of your account was found. Set up recovery to get a recovery key."
                )
            }
            RecoveryStatus::Disabled => {
                diddy_i18n::t!(
                    "No other session of your account was found and recovery is not set up. Sign in on a verified session and refresh."
                )
            }
            _ => {
                diddy_i18n::t!(
                    "No other session of your account was found. Sign in on another device and refresh, or use your recovery key."
                )
            }
        },
    }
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
    let other_device = other_device_option(status);
    let setup = status.can_set_up_recovery();
    let recovery_key = if setup {
        VerifyOption {
            enabled: true,
            hint: diddy_i18n::t!("Create a recovery key and save it somewhere safe."),
        }
    } else if status.recovery == RecoveryStatus::Disabled {
        VerifyOption {
            enabled: false,
            hint: diddy_i18n::t!("Recovery is not set up for this account."),
        }
    } else {
        VerifyOption {
            enabled: true,
            hint: diddy_i18n::t!(
                "Enter the recovery key or passphrase you saved when you set up recovery."
            ),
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
    if prompted {
        diddy_i18n::t!("Skip for now")
    } else {
        diddy_i18n::t!("Close")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::BackupStatus;

    fn unverified() -> EncryptionStatus {
        EncryptionStatus {
            device: DeviceVerification::Unverified,
            has_identity: true,
            recovery: RecoveryStatus::Incomplete,
            other_sessions: true,
            requestable_sessions: 1,
            ..Default::default()
        }
    }

    #[test]
    fn asks_once_for_an_unverified_session_of_an_existing_identity() {
        assert!(should_prompt(&unverified(), false, false, false));
        assert!(!should_prompt(&unverified(), false, true, false));
        // The server does not know the session any more.
        assert!(!should_prompt(&unverified(), true, false, false));
        // Not over another dialog or a running verification.
        assert!(!should_prompt(&unverified(), false, false, true));
    }

    #[test]
    fn stays_quiet_while_unknown_verified_or_without_identity() {
        let mut status = unverified();
        status.device = DeviceVerification::Unknown;
        assert!(!should_prompt(&status, false, false, false));
        status.device = DeviceVerification::Verified;
        assert!(!should_prompt(&status, false, false, false));
        // Nothing to verify against yet: recovery setup creates the identity.
        let mut status = unverified();
        status.has_identity = false;
        assert!(!should_prompt(&status, false, false, false));
    }

    #[test]
    fn the_choice_is_over_once_the_session_is_verified() {
        let mut status = unverified();
        assert!(!choice_is_over(&status, true));
        status.device = DeviceVerification::Verified;
        assert!(choice_is_over(&status, true));
        // "Continue" in the settings: the signing keys are still missing.
        assert!(!choice_is_over(&status, false));
        status.cross_signing = diddy_core::CrossSigningStatus {
            has_master: true,
            has_self_signing: true,
            has_user_signing: true,
        };
        assert!(choice_is_over(&status, false));
    }

    #[test]
    fn options_follow_what_the_account_has() {
        let options = verify_options(&unverified());
        assert!(options.other_device.enabled);
        assert!(options.recovery_key.enabled);
        assert!(options.offer_reset);

        let mut status = unverified();
        status.other_sessions = false;
        status.requestable_sessions = 0;
        status.recovery = RecoveryStatus::Disabled;
        let options = verify_options(&status);
        assert!(!options.other_device.enabled);
        assert!(options.other_device.hint.contains("No other session"));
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
    fn unsigned_sessions_are_still_offered_a_request() {
        let mut status = unverified();
        status.other_sessions = false;
        let option = verify_options(&status).other_device;
        assert!(option.enabled);
        assert!(option.hint.contains("None of them is verified"));
        assert!(option.hint.contains("recovery key"));
    }

    #[test]
    fn without_any_session_the_sheet_points_at_recovery() {
        let mut status = unverified();
        status.other_sessions = false;
        status.requestable_sessions = 0;
        let option = verify_options(&status).other_device;
        assert!(!option.enabled);
        assert!(option.hint.contains("use your recovery key"));
        // Recovery can still be created from this session.
        status.recovery = RecoveryStatus::Disabled;
        status.cross_signing = diddy_core::CrossSigningStatus {
            has_master: true,
            has_self_signing: true,
            has_user_signing: true,
        };
        let option = verify_options(&status).other_device;
        assert!(!option.enabled);
        assert!(option.hint.contains("Set up recovery"));
        // Disabled and not settable here: nothing to point at but a session.
        status.cross_signing = Default::default();
        assert!(
            verify_options(&status)
                .other_device
                .hint
                .contains("not set up")
        );
    }

    /// A new account: verified, with a backup and no recovery key.
    fn fresh() -> EncryptionStatus {
        EncryptionStatus {
            device: DeviceVerification::Verified,
            has_identity: true,
            recovery: RecoveryStatus::Disabled,
            backup: BackupStatus::Enabled,
            cross_signing: diddy_core::CrossSigningStatus {
                has_master: true,
                has_self_signing: true,
                has_user_signing: true,
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_new_account_lacks_a_recovery_key() {
        assert!(recovery_missing(&fresh(), false));
        let mut status = fresh();
        status.backup = BackupStatus::Downloading;
        assert!(recovery_missing(&status, false));
        assert!(!recovery_missing(&fresh(), true));
    }

    #[test]
    fn no_recovery_key_is_asked_for_where_one_is_set_up_or_not_wanted() {
        let mut status = fresh();
        status.recovery = RecoveryStatus::Enabled;
        assert!(!recovery_missing(&status, false));
        // Turned off on purpose, which takes the backup with it.
        let mut status = fresh();
        status.backup = BackupStatus::Inactive;
        assert!(!recovery_missing(&status, false));
        // This session could not upload the keys of the identity.
        let mut status = fresh();
        status.device = DeviceVerification::Unverified;
        status.cross_signing = Default::default();
        assert!(!recovery_missing(&status, false));
        assert!(!recovery_missing(&EncryptionStatus::default(), false));
    }

    #[test]
    fn the_guide_never_offers_a_second_key() {
        assert_eq!(recovery_offer(&fresh(), false), RecoveryOffer::Create);
        let mut status = fresh();
        for recovery in [RecoveryStatus::Enabled, RecoveryStatus::Incomplete] {
            status.recovery = recovery;
            assert_eq!(recovery_offer(&status, false), RecoveryOffer::AlreadySetUp);
        }
        status.recovery = RecoveryStatus::Unknown;
        assert_eq!(recovery_offer(&status, false), RecoveryOffer::Nothing);
        assert_eq!(recovery_offer(&fresh(), true), RecoveryOffer::Nothing);
    }

    #[test]
    fn the_settings_list_says_what_is_missing() {
        assert_eq!(encryption_value(&fresh(), false), Some("No recovery key"));
        let mut status = fresh();
        status.recovery = RecoveryStatus::Enabled;
        assert_eq!(encryption_value(&status, false), Some("Verified"));
        assert_eq!(encryption_value(&unverified(), false), Some("Not verified"));
        assert_eq!(encryption_value(&EncryptionStatus::default(), false), None);
    }

    #[test]
    fn the_prompt_can_be_put_off() {
        assert_eq!(dismiss_label(true), "Skip for now");
        assert_eq!(dismiss_label(false), "Close");
    }
}
