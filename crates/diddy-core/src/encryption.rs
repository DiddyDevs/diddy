//! Plain-data model of end-to-end encryption state and the pure logic around
//! it. The UI sees only these types; [`crate::encryption_service`] fills them
//! from matrix-sdk.

use matrix_sdk::encryption::{
    BackupDownloadStrategy, EncryptionSettings, VerificationState,
    backups::BackupState,
    recovery::RecoveryState,
    verification::{CancelInfo, Emoji},
};
use matrix_sdk::ruma::events::key::verification::cancel::CancelCode;

/// What the client builder should enable, on login and on restore.
///
/// Cross-signing is bootstrapped for brand-new accounts only (the SDK checks
/// whether an identity exists), a backup is created only if the account has
/// none and has not disabled backups, and room keys are downloaded from the
/// backup once its key arrives (after verification or recovery).
pub fn encryption_settings() -> EncryptionSettings {
    EncryptionSettings {
        auto_enable_cross_signing: true,
        auto_enable_backups: true,
        backup_download_strategy: BackupDownloadStrategy::OneShot,
    }
}

/// Is this session trusted by the account's cross-signing identity?
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceVerification {
    #[default]
    Unknown,
    Verified,
    Unverified,
}

impl From<VerificationState> for DeviceVerification {
    fn from(state: VerificationState) -> Self {
        match state {
            VerificationState::Unknown => Self::Unknown,
            VerificationState::Verified => Self::Verified,
            VerificationState::Unverified => Self::Unverified,
        }
    }
}

/// Secret storage ("recovery key") state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecoveryStatus {
    #[default]
    Unknown,
    /// Set up and this session has all the secrets.
    Enabled,
    /// Not set up.
    Disabled,
    /// Set up, but this session lacks some secrets: it has to be recovered.
    Incomplete,
}

impl From<RecoveryState> for RecoveryStatus {
    fn from(state: RecoveryState) -> Self {
        match state {
            RecoveryState::Unknown => Self::Unknown,
            RecoveryState::Enabled => Self::Enabled,
            RecoveryState::Disabled => Self::Disabled,
            RecoveryState::Incomplete => Self::Incomplete,
        }
    }
}

/// Server-side room key backup state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackupStatus {
    /// No active backup (or not determined yet).
    #[default]
    Inactive,
    /// Creating, enabling, resuming or turning off.
    Busy,
    Enabled,
    /// Enabled and currently fetching room keys.
    Downloading,
}

impl From<BackupState> for BackupStatus {
    fn from(state: BackupState) -> Self {
        match state {
            BackupState::Unknown => Self::Inactive,
            BackupState::Creating
            | BackupState::Enabling
            | BackupState::Resuming
            | BackupState::Disabling => Self::Busy,
            BackupState::Enabled => Self::Enabled,
            BackupState::Downloading => Self::Downloading,
        }
    }
}

impl BackupStatus {
    /// Room keys are being backed up.
    pub fn is_on(self) -> bool {
        matches!(self, Self::Enabled | Self::Downloading)
    }
}

/// Which private cross-signing keys this session holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrossSigningStatus {
    pub has_master: bool,
    pub has_self_signing: bool,
    pub has_user_signing: bool,
}

impl CrossSigningStatus {
    pub fn is_complete(&self) -> bool {
        self.has_master && self.has_self_signing && self.has_user_signing
    }
}

/// Everything the Security panel and the "verify this session" banner need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncryptionStatus {
    pub device: DeviceVerification,
    pub cross_signing: CrossSigningStatus,
    pub recovery: RecoveryStatus,
    pub backup: BackupStatus,
    /// The account has a cross-signing identity (this session may lack its keys).
    pub has_identity: bool,
    /// Another session could verify this one.
    pub other_sessions: bool,
}

impl EncryptionStatus {
    /// Show the "verify this session" prompt. `Unknown` stays quiet so the
    /// banner does not flash while the first key query is in flight.
    pub fn needs_verification(&self) -> bool {
        self.device == DeviceVerification::Unverified
    }

    /// Setting up recovery here only works if we can upload the secrets.
    pub fn can_set_up_recovery(&self) -> bool {
        self.recovery == RecoveryStatus::Disabled
            && (!self.has_identity || self.cross_signing.is_complete())
    }
}

/// Asked before signing out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogoutCheck {
    /// This is the account's only session, so its keys exist nowhere else.
    pub last_session: bool,
    pub recovery_enabled: bool,
}

impl LogoutCheck {
    /// Signing out would make the encrypted history unreadable for good.
    pub fn should_warn(&self) -> bool {
        self.last_session && !self.recovery_enabled
    }
}

/// The account password is needed to complete a user-interactive auth step
/// (uploading or resetting cross-signing keys). Retry with the password.
#[derive(Debug)]
pub struct PasswordRequired;

impl std::fmt::Display for PasswordRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("your account password is required for this step")
    }
}

impl std::error::Error for PasswordRequired {}

/// Whether `err` asks the UI to collect the account password and retry.
pub fn is_password_required(err: &anyhow::Error) -> bool {
    err.downcast_ref::<PasswordRequired>().is_some()
}

/// One verification flow (a request and whatever it turned into).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerificationFlow {
    pub flow_id: String,
    pub other_user_id: String,
    /// `Display name (DEVICEID)` of the other session, once known.
    pub other_device: Option<String>,
    /// Verifying one of our own sessions rather than another user.
    pub is_self_verification: bool,
    pub we_started: bool,
    pub stage: VerificationStage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerificationStage {
    /// The other side asked; waiting for us to accept or decline.
    Incoming,
    /// We asked; waiting for the other side to accept.
    Requested,
    /// Both sides agreed. The other side can scan `qr`, or both can compare
    /// emojis.
    Ready {
        qr: Option<QrImage>,
        emoji_available: bool,
    },
    /// The other side scanned our QR code; confirm that it showed success.
    QrScanned,
    /// Emoji comparison started, keys not exchanged yet.
    EmojiWaiting,
    /// Compare these with the other side.
    Emoji {
        emojis: Vec<EmojiEntry>,
        decimals: (u16, u16, u16),
    },
    /// We confirmed; waiting for the other side.
    Confirming,
    Done,
    Cancelled {
        reason: String,
        by_us: bool,
    },
}

impl VerificationStage {
    /// No further updates will arrive.
    pub fn is_finished(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmojiEntry {
    pub symbol: String,
    /// English name from the Matrix specification, e.g. "Dog".
    pub name: String,
}

/// `Display name (DEVICEID)`, or just the id for a session without a name.
pub fn describe_device(display_name: Option<&str>, device_id: &str) -> String {
    match display_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{name} ({device_id})"),
        None => device_id.to_owned(),
    }
}

/// The seven emojis in display order.
pub fn emoji_entries(emojis: &[Emoji; 7]) -> Vec<EmojiEntry> {
    emojis
        .iter()
        .map(|emoji| EmojiEntry {
            symbol: emoji.symbol.to_owned(),
            name: emoji.description.to_owned(),
        })
        .collect()
}

/// A QR code as a square grid of modules, so the UI can draw it without a QR
/// library. Does not include the quiet zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrImage {
    width: usize,
    dark: Vec<bool>,
}

impl QrImage {
    /// Row-major `modules`; `None` if the length is not `width * width`.
    pub fn from_modules(width: usize, dark: Vec<bool>) -> Option<Self> {
        (width > 0 && dark.len() == width * width).then_some(Self { width, dark })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// Out-of-range coordinates are light.
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        x < self.width && y < self.width && self.dark[y * self.width + x]
    }
}

/// Verification requests expire after ten minutes (Matrix spec); an older
/// to-device request left in the sync backlog must not pop up a dialog.
pub const REQUEST_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// Whether a request sent at `sent_ms` (Unix milliseconds) may still be
/// answered at `now_ms`. Timestamps slightly in the future (clock skew) count
/// as fresh.
pub fn is_request_fresh(sent_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(sent_ms) <= REQUEST_TIMEOUT_MS
}

/// Human-readable explanation of why a flow ended.
pub fn cancel_message(code: &CancelCode, fallback: &str) -> String {
    match code {
        CancelCode::User => "The verification was cancelled.".to_owned(),
        CancelCode::Timeout => "The verification timed out.".to_owned(),
        CancelCode::MismatchedSas => {
            "The emojis did not match. Someone may be trying to intercept the verification, so \
             only try again if you are sure."
                .to_owned()
        }
        CancelCode::KeyMismatch | CancelCode::UserMismatch => {
            "The keys did not match, so the verification was stopped.".to_owned()
        }
        CancelCode::Accepted => "Another session already accepted this request.".to_owned(),
        _ if fallback.is_empty() => "The verification was cancelled.".to_owned(),
        _ => format!("The verification failed: {fallback}."),
    }
}

/// [`cancel_message`] for matrix-sdk's cancel info.
pub fn cancelled_stage(info: &CancelInfo) -> VerificationStage {
    VerificationStage::Cancelled {
        reason: cancel_message(info.cancel_code(), info.reason()),
        by_us: info.cancelled_by_us(),
    }
}

/// Characters of the Matrix recovery key encoding (base58, Bitcoin alphabet).
const BASE58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// A recovery key is 35 bytes in base58, i.e. 47 to 48 characters.
const RECOVERY_KEY_LEN: std::ops::RangeInclusive<usize> = 46..=50;

/// Displays a recovery key in groups of four characters, as Element does, so
/// it is easier to read out and copy by hand.
pub fn format_recovery_key(key: &str) -> String {
    let compact: Vec<char> = key.chars().filter(|c| !c.is_whitespace()).collect();
    compact
        .chunks(4)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `input`, ignoring whitespace, has the shape of a recovery key.
pub fn looks_like_recovery_key(input: &str) -> bool {
    let compact: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    RECOVERY_KEY_LEN.contains(&compact.chars().count())
        && compact.chars().all(|c| BASE58.contains(c))
}

/// Prepares what the user typed for [`crate::Core::recover`]. A key may be
/// pasted with spaces or line breaks; those are stripped. Anything else is a
/// passphrase, which must stay exactly as typed apart from the ends.
pub fn recovery_input(input: &str) -> String {
    if looks_like_recovery_key(input) {
        input.chars().filter(|c| !c.is_whitespace()).collect()
    } else {
        input.trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_sdk_states() {
        assert_eq!(
            DeviceVerification::from(VerificationState::Verified),
            DeviceVerification::Verified
        );
        assert_eq!(
            DeviceVerification::from(VerificationState::Unverified),
            DeviceVerification::Unverified
        );
        assert_eq!(
            DeviceVerification::from(VerificationState::Unknown),
            DeviceVerification::Unknown
        );
        assert_eq!(
            RecoveryStatus::from(RecoveryState::Incomplete),
            RecoveryStatus::Incomplete
        );
        assert_eq!(
            RecoveryStatus::from(RecoveryState::Disabled),
            RecoveryStatus::Disabled
        );
        assert_eq!(
            RecoveryStatus::from(RecoveryState::Enabled),
            RecoveryStatus::Enabled
        );
        assert_eq!(
            RecoveryStatus::from(RecoveryState::Unknown),
            RecoveryStatus::Unknown
        );
        assert_eq!(
            BackupStatus::from(BackupState::Unknown),
            BackupStatus::Inactive
        );
        assert_eq!(
            BackupStatus::from(BackupState::Creating),
            BackupStatus::Busy
        );
        assert_eq!(
            BackupStatus::from(BackupState::Disabling),
            BackupStatus::Busy
        );
        assert_eq!(
            BackupStatus::from(BackupState::Enabled),
            BackupStatus::Enabled
        );
        assert_eq!(
            BackupStatus::from(BackupState::Downloading),
            BackupStatus::Downloading
        );
        assert!(BackupStatus::Downloading.is_on());
        assert!(!BackupStatus::Busy.is_on());
    }

    #[test]
    fn banner_only_for_known_unverified() {
        let mut status = EncryptionStatus::default();
        assert!(!status.needs_verification());
        status.device = DeviceVerification::Unverified;
        assert!(status.needs_verification());
        status.device = DeviceVerification::Verified;
        assert!(!status.needs_verification());
    }

    #[test]
    fn recovery_setup_needs_keys_when_identity_exists() {
        let mut status = EncryptionStatus {
            recovery: RecoveryStatus::Disabled,
            ..Default::default()
        };
        // No identity yet: setting up recovery creates one.
        assert!(status.can_set_up_recovery());
        status.has_identity = true;
        assert!(!status.can_set_up_recovery());
        status.cross_signing = CrossSigningStatus {
            has_master: true,
            has_self_signing: true,
            has_user_signing: true,
        };
        assert!(status.can_set_up_recovery());
        status.recovery = RecoveryStatus::Enabled;
        assert!(!status.can_set_up_recovery());
    }

    #[test]
    fn logout_warns_only_for_last_session_without_recovery() {
        let check = |last_session, recovery_enabled| {
            LogoutCheck {
                last_session,
                recovery_enabled,
            }
            .should_warn()
        };
        assert!(check(true, false));
        assert!(!check(true, true));
        assert!(!check(false, false));
        assert!(!check(false, true));
    }

    #[test]
    fn emojis_keep_order_and_names() {
        let emojis = [
            Emoji {
                symbol: "🐶",
                description: "Dog",
            },
            Emoji {
                symbol: "🐱",
                description: "Cat",
            },
            Emoji {
                symbol: "🦁",
                description: "Lion",
            },
            Emoji {
                symbol: "🐎",
                description: "Horse",
            },
            Emoji {
                symbol: "🦄",
                description: "Unicorn",
            },
            Emoji {
                symbol: "🐷",
                description: "Pig",
            },
            Emoji {
                symbol: "🐘",
                description: "Elephant",
            },
        ];
        let entries = emoji_entries(&emojis);
        assert_eq!(entries.len(), 7);
        assert_eq!(entries[0].symbol, "🐶");
        assert_eq!(entries[0].name, "Dog");
        assert_eq!(entries[6].name, "Elephant");
    }

    #[test]
    fn device_description() {
        assert_eq!(describe_device(Some("Phone"), "ABC"), "Phone (ABC)");
        assert_eq!(describe_device(Some("  "), "ABC"), "ABC");
        assert_eq!(describe_device(None, "ABC"), "ABC");
    }

    #[test]
    fn qr_image_checks_size_and_bounds() {
        assert!(QrImage::from_modules(0, vec![]).is_none());
        assert!(QrImage::from_modules(2, vec![true; 3]).is_none());
        let qr = QrImage::from_modules(2, vec![true, false, false, true]).expect("valid");
        assert_eq!(qr.width(), 2);
        assert!(qr.is_dark(0, 0));
        assert!(!qr.is_dark(1, 0));
        assert!(!qr.is_dark(0, 1));
        assert!(qr.is_dark(1, 1));
        assert!(!qr.is_dark(2, 0));
        assert!(!qr.is_dark(0, 2));
    }

    #[test]
    fn request_freshness() {
        let now = 1_000_000_000;
        assert!(is_request_fresh(now, now));
        assert!(is_request_fresh(now - REQUEST_TIMEOUT_MS, now));
        assert!(!is_request_fresh(now - REQUEST_TIMEOUT_MS - 1, now));
        // Sender clock ahead of ours.
        assert!(is_request_fresh(now + 5_000, now));
    }

    #[test]
    fn cancel_messages() {
        assert!(cancel_message(&CancelCode::User, "").contains("cancelled"));
        assert!(cancel_message(&CancelCode::Timeout, "").contains("timed out"));
        assert!(cancel_message(&CancelCode::MismatchedSas, "").contains("did not match"));
        assert!(cancel_message(&CancelCode::Accepted, "").contains("Another session"));
        assert_eq!(
            cancel_message(&CancelCode::UnknownMethod, "Unknown method"),
            "The verification failed: Unknown method."
        );
        assert_eq!(
            cancel_message(&CancelCode::UnknownMethod, ""),
            "The verification was cancelled."
        );
    }

    #[test]
    fn stage_finished() {
        assert!(VerificationStage::Done.is_finished());
        assert!(
            VerificationStage::Cancelled {
                reason: String::new(),
                by_us: true
            }
            .is_finished()
        );
        assert!(!VerificationStage::Confirming.is_finished());
        assert!(!VerificationStage::Incoming.is_finished());
    }

    const KEY: &str = "EsTc LW2K PGiF wKEA 3As5 g5c4 BXwk qeeJ ZJV8 Q9fu gUMN UE4d";

    #[test]
    fn recovery_key_grouping_is_idempotent() {
        let compact: String = KEY.split_whitespace().collect();
        assert_eq!(format_recovery_key(&compact), KEY);
        assert_eq!(format_recovery_key(KEY), KEY);
        assert_eq!(format_recovery_key("  \n"), "");
        assert_eq!(format_recovery_key("abcde"), "abcd e");
    }

    #[test]
    fn recognises_recovery_keys() {
        assert!(looks_like_recovery_key(KEY));
        assert!(looks_like_recovery_key(&KEY.replace(' ', "\n")));
        // Zero, O, I and l are not base58.
        assert!(!looks_like_recovery_key(&KEY.replace('E', "0")));
        assert!(!looks_like_recovery_key("correct horse battery staple"));
        assert!(!looks_like_recovery_key(""));
    }

    #[test]
    fn recovery_input_strips_key_whitespace_only() {
        let compact: String = KEY.split_whitespace().collect();
        assert_eq!(recovery_input(&format!("  {KEY}\n")), compact);
        // Passphrases keep inner spacing.
        assert_eq!(
            recovery_input("  correct horse  battery "),
            "correct horse  battery"
        );
    }

    #[test]
    fn password_required_is_detectable() {
        let err = anyhow::Error::new(PasswordRequired);
        assert!(is_password_required(&err));
        assert!(!is_password_required(&anyhow::anyhow!("other")));
    }
}
