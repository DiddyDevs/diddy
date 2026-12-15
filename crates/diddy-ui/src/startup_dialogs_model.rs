//! Which dialog comes first when several are due, and how wide the sheets of
//! the introductions are. Pure, so the rules are tested without a window;
//! the views only read them.
//!
//! One dialog at a time, most urgent first:
//!
//! 1. the Matrix introduction, which the person asked for or which greets a
//!    first start before anything else;
//! 2. verifying this session, because without it encrypted messages stay
//!    unreadable;
//! 3. the "Welcome to Diddy" guide, which only shows what is new.
//!
//! Verification and the guide are both due right after a login, and nothing
//! used to order them: the guide was drawn over the verification dialog.

use std::time::Duration;

use diddy_core::{DeviceVerification, EncryptionStatus};

/// How long the guide waits for the verification state of a new session to
/// arrive, so that it does not appear for a moment and then make room for the
/// verification dialog. After this it shows anyway: a state that never
/// arrives must not hide the guide for good.
pub const STATE_GRACE: Duration = Duration::from_secs(3);

/// What the "Welcome to Diddy" guide has to give way to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuideBlockers {
    /// The Matrix introduction is open.
    pub intro_open: bool,
    /// A verification dialog is open or about to open, or a verification is
    /// under way.
    pub verification: bool,
    /// Whether this session is verified is not known yet.
    pub verification_unknown: bool,
}

impl GuideBlockers {
    /// Whether the guide shows now. `waited` is the time since the guide was
    /// ready to show.
    pub fn allows_guide(self, waited: Duration) -> bool {
        !self.intro_open
            && !self.verification
            && (!self.verification_unknown || waited >= STATE_GRACE)
    }
}

/// Whether the encryption status of a session says verification may still
/// come up by itself.
pub fn verification_unknown(status: &EncryptionStatus) -> bool {
    status.device == DeviceVerification::Unknown
}

/// The width of a dialog sheet: its `max` width, or the window's minus a
/// margin on each side where the window is narrower, so the sheet is never
/// stretched across a wide window and never touches the edge of a narrow one.
pub fn sheet_width(window_width: f32, max: f32) -> f32 {
    const MARGIN: f32 = 16.;
    (window_width - 2. * MARGIN).clamp(0., max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: GuideBlockers = GuideBlockers {
        intro_open: false,
        verification: false,
        verification_unknown: false,
    };

    #[test]
    fn the_guide_shows_when_nothing_else_is_due() {
        assert!(NOTHING.allows_guide(Duration::ZERO));
    }

    #[test]
    fn the_guide_gives_way_to_the_introduction_and_to_verification() {
        let intro = GuideBlockers {
            intro_open: true,
            ..NOTHING
        };
        let verification = GuideBlockers {
            verification: true,
            ..NOTHING
        };
        for blockers in [intro, verification] {
            // However long it waited.
            assert!(!blockers.allows_guide(Duration::ZERO));
            assert!(!blockers.allows_guide(Duration::from_secs(60)));
        }
    }

    #[test]
    fn an_unknown_state_holds_the_guide_back_only_for_a_moment() {
        let unknown = GuideBlockers {
            verification_unknown: true,
            ..NOTHING
        };
        assert!(!unknown.allows_guide(Duration::ZERO));
        assert!(!unknown.allows_guide(STATE_GRACE - Duration::from_millis(1)));
        assert!(unknown.allows_guide(STATE_GRACE));
    }

    #[test]
    fn a_known_state_does_not_wait() {
        let mut status = EncryptionStatus::default();
        assert!(verification_unknown(&status));
        status.device = DeviceVerification::Verified;
        assert!(!verification_unknown(&status));
        status.device = DeviceVerification::Unverified;
        assert!(!verification_unknown(&status));
    }

    #[test]
    fn sheets_are_capped_on_wide_windows_and_keep_a_margin_on_narrow_ones() {
        assert_eq!(sheet_width(2560., 560.), 560.);
        assert_eq!(sheet_width(592., 560.), 560.);
        assert_eq!(sheet_width(400., 560.), 368.);
        assert_eq!(sheet_width(30., 560.), 0.);
        assert_eq!(sheet_width(0., 540.), 0.);
    }
}
