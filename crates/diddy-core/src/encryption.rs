//! Plain-data model of end-to-end encryption state and the pure logic around
//! it. The UI sees only these types; [`crate::encryption_service`] fills them
//! from matrix-sdk.

use diddy_i18n::{t, tc};
use matrix_sdk::encryption::{
    BackupDownloadStrategy, EncryptionSettings, VerificationState,
    backups::BackupState,
    recovery::RecoveryState,
    verification::{CancelInfo, Emoji},
};
use matrix_sdk::ruma::events::key::verification::cancel::CancelCode;

use matrix_sdk_base::store::QueueWedgeError;

/// What the client builder should enable, on login and on restore.
///
/// Cross-signing is bootstrapped for brand-new accounts only (the SDK checks
/// whether an identity exists), a backup is created only if the account has
/// none and has not disabled backups, and a room key is downloaded from the
/// backup when a message cannot be read without it. Downloading all of them at
/// once held up old messages for minutes on an account with thousands of keys.
pub fn encryption_settings() -> EncryptionSettings {
    EncryptionSettings {
        auto_enable_cross_signing: true,
        auto_enable_backups: true,
        backup_download_strategy: BackupDownloadStrategy::AfterDecryptionFailure,
    }
}

/// Words for a send that "Only verified devices" refused, and whether
/// verifying this session fixes it. `None` for every other failure.
pub(crate) fn refused_send(error: &QueueWedgeError) -> Option<(String, bool)> {
    match error {
        QueueWedgeError::CrossVerificationRequired => Some((
            t!("This session is not verified. Verify it, then retry.").to_owned(),
            true,
        )),
        QueueWedgeError::IdentityViolations { users } => {
            let users: Vec<&str> = users.iter().map(|user| user.as_str()).collect();
            Some((
                diddy_i18n::t!(
                    "Identity changed since you verified: {{users}}. Open their profile to verify them again, or turn off “Only verified devices”.",
                    users = users.join(", ")
                ),
                false,
            ))
        }
        // `InsecureDevices` needs a strategy we never use.
        _ => None,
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
    /// Another session could verify this one: it is signed by the account's
    /// identity.
    pub other_sessions: bool,
    /// Other sessions of the account that can receive a verification request,
    /// signed or not. A session that skipped verification is not signed, yet
    /// it can still answer; see [`can_receive_request`].
    pub requestable_sessions: usize,
    /// Other devices of this account without the owner's signature.
    pub other_unverified: usize,
}

impl EncryptionStatus {
    /// Only a trusted session with the self-signing key can sign a second
    /// device. Comparing two unsigned devices cannot restore account trust.
    pub fn can_verify_another_device(&self) -> bool {
        self.has_identity
            && self.device == DeviceVerification::Verified
            && self.cross_signing.has_self_signing
    }

    /// Show the "verify this session" prompt. `Unknown` stays quiet so the
    /// banner does not flash while the first key query is in flight.
    pub fn needs_verification(&self) -> bool {
        self.device == DeviceVerification::Unverified
    }

    /// Vouching for somebody else takes a trusted session with the key that
    /// signs other people. Without it a comparison finishes and verifies
    /// nobody.
    pub fn can_verify_people(&self) -> bool {
        self.has_identity
            && self.device == DeviceVerification::Verified
            && self.cross_signing.has_user_signing
    }

    /// Setting up recovery here only works if we can upload the secrets.
    pub fn can_set_up_recovery(&self) -> bool {
        self.recovery == RecoveryStatus::Disabled
            && (!self.has_identity || self.cross_signing.is_complete())
    }
}

/// Whether the identity of somebody else is one the account has vouched for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonTrust {
    /// They have no encryption identity, so there is nothing to verify.
    NoIdentity,
    Unverified,
    Verified,
    /// They were verified once and the signature does not hold any more.
    Changed,
}

pub fn person_trust(has_identity: bool, verified: bool, violated: bool) -> PersonTrust {
    match (has_identity, violated, verified) {
        (false, _, _) => PersonTrust::NoIdentity,
        (true, true, _) => PersonTrust::Changed,
        (true, false, true) => PersonTrust::Verified,
        (true, false, false) => PersonTrust::Unverified,
    }
}

/// Whether somebody else can be asked to verify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskPerson {
    Yes,
    /// This session cannot vouch for anybody yet.
    VerifyYourselfFirst,
    /// There is no direct chat they have joined, which the request goes to.
    NoChat,
}

pub fn ask_person(status: &EncryptionStatus, joined_chat: bool) -> AskPerson {
    if !status.can_verify_people() {
        AskPerson::VerifyYourselfFirst
    } else if !joined_chat {
        AskPerson::NoChat
    } else {
        AskPerson::Yes
    }
}

/// What a profile says and offers about verifying somebody else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersonVerification {
    pub trust: PersonTrust,
    pub ask: AskPerson,
}

/// Whether a session of our own account can be sent a verification request.
/// Being signed by the account's identity is deliberately not required: a
/// session that skipped verification at login is unsigned but still answers.
pub fn can_receive_request(
    is_this_session: bool,
    blacklisted: bool,
    dehydrated: bool,
    has_olm_key: bool,
) -> bool {
    !is_this_session && !blacklisted && !dehydrated && has_olm_key
}

/// A request that its sender withdrew before this side answered it (the
/// sender asked several sessions and another one took it) needs no dialog.
/// Cancelled after being answered, it still says why.
pub fn withdrawn_if_unanswered(
    stage: VerificationStage,
    own_session: bool,
    unanswered: bool,
) -> VerificationStage {
    match stage {
        VerificationStage::Cancelled {
            reason,
            by_us: false,
            kind: CancelKind::User,
        } if own_session && unanswered => VerificationStage::Cancelled {
            reason,
            by_us: false,
            kind: CancelKind::AcceptedElsewhere,
        },
        other => other,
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
    pub id: crate::VerificationId,
    /// `Display name (DEVICEID)` of the other session, once known.
    pub other_device: Option<String>,
    /// Verifying one of our own sessions rather than another user.
    pub is_self_verification: bool,
    /// This session was not verified when the flow began, so the flow is about
    /// this one. It stays like that when the flow has verified it.
    pub for_this_session: bool,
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
        kind: CancelKind,
    },
}

impl VerificationStage {
    /// No further updates will arrive.
    pub fn is_finished(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled { .. })
    }

    /// An ending the user needs no dialog for: they cancelled or declined
    /// themselves, or another of their sessions took the request. Mismatches
    /// and timeouts are never quiet, even when this side sent the cancel.
    pub fn is_quiet_end(&self) -> bool {
        match self {
            Self::Cancelled { kind, by_us, .. } => match kind {
                CancelKind::User => *by_us,
                CancelKind::AcceptedElsewhere => true,
                _ => false,
            },
            _ => false,
        }
    }
}

/// Why a verification flow ended early, in the terms the UI explains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelKind {
    /// Someone pressed Cancel or Decline.
    User,
    /// Nobody answered in time.
    Timeout,
    /// The emojis or numbers did not match.
    Mismatch,
    /// The keys or the user did not match what was expected.
    KeyMismatch,
    /// Another session of the account accepted the request.
    AcceptedElsewhere,
    /// Anything else, such as an unsupported method.
    Other,
}

impl From<&CancelCode> for CancelKind {
    fn from(code: &CancelCode) -> Self {
        match code {
            CancelCode::User => Self::User,
            CancelCode::Timeout => Self::Timeout,
            CancelCode::MismatchedSas => Self::Mismatch,
            CancelCode::KeyMismatch | CancelCode::UserMismatch => Self::KeyMismatch,
            CancelCode::Accepted => Self::AcceptedElsewhere,
            _ => Self::Other,
        }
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

impl EmojiEntry {
    /// The name in the interface language, with the wording of the Matrix
    /// specification: the user compares it with the other device's. A name
    /// the specification does not have is shown as it is.
    pub fn label(&self) -> &str {
        match self.name.as_str() {
            "Dog" => tc!("verification emoji", "Dog"),
            "Cat" => tc!("verification emoji", "Cat"),
            "Lion" => tc!("verification emoji", "Lion"),
            "Horse" => tc!("verification emoji", "Horse"),
            "Unicorn" => tc!("verification emoji", "Unicorn"),
            "Pig" => tc!("verification emoji", "Pig"),
            "Elephant" => tc!("verification emoji", "Elephant"),
            "Rabbit" => tc!("verification emoji", "Rabbit"),
            "Panda" => tc!("verification emoji", "Panda"),
            "Rooster" => tc!("verification emoji", "Rooster"),
            "Penguin" => tc!("verification emoji", "Penguin"),
            "Turtle" => tc!("verification emoji", "Turtle"),
            "Fish" => tc!("verification emoji", "Fish"),
            "Octopus" => tc!("verification emoji", "Octopus"),
            "Butterfly" => tc!("verification emoji", "Butterfly"),
            "Flower" => tc!("verification emoji", "Flower"),
            "Tree" => tc!("verification emoji", "Tree"),
            "Cactus" => tc!("verification emoji", "Cactus"),
            "Mushroom" => tc!("verification emoji", "Mushroom"),
            "Globe" => tc!("verification emoji", "Globe"),
            "Moon" => tc!("verification emoji", "Moon"),
            "Cloud" => tc!("verification emoji", "Cloud"),
            "Fire" => tc!("verification emoji", "Fire"),
            "Banana" => tc!("verification emoji", "Banana"),
            "Apple" => tc!("verification emoji", "Apple"),
            "Strawberry" => tc!("verification emoji", "Strawberry"),
            "Corn" => tc!("verification emoji", "Corn"),
            "Pizza" => tc!("verification emoji", "Pizza"),
            "Cake" => tc!("verification emoji", "Cake"),
            "Heart" => tc!("verification emoji", "Heart"),
            "Smiley" => tc!("verification emoji", "Smiley"),
            "Robot" => tc!("verification emoji", "Robot"),
            "Hat" => tc!("verification emoji", "Hat"),
            "Glasses" => tc!("verification emoji", "Glasses"),
            "Spanner" => tc!("verification emoji", "Spanner"),
            "Santa" => tc!("verification emoji", "Santa"),
            "Thumbs Up" => tc!("verification emoji", "Thumbs Up"),
            "Umbrella" => tc!("verification emoji", "Umbrella"),
            "Hourglass" => tc!("verification emoji", "Hourglass"),
            "Clock" => tc!("verification emoji", "Clock"),
            "Gift" => tc!("verification emoji", "Gift"),
            "Light Bulb" => tc!("verification emoji", "Light Bulb"),
            "Book" => tc!("verification emoji", "Book"),
            "Pencil" => tc!("verification emoji", "Pencil"),
            "Paperclip" => tc!("verification emoji", "Paperclip"),
            "Scissors" => tc!("verification emoji", "Scissors"),
            "Lock" => tc!("verification emoji", "Lock"),
            "Key" => tc!("verification emoji", "Key"),
            "Hammer" => tc!("verification emoji", "Hammer"),
            "Telephone" => tc!("verification emoji", "Telephone"),
            "Flag" => tc!("verification emoji", "Flag"),
            "Train" => tc!("verification emoji", "Train"),
            "Bicycle" => tc!("verification emoji", "Bicycle"),
            "Aeroplane" => tc!("verification emoji", "Aeroplane"),
            "Rocket" => tc!("verification emoji", "Rocket"),
            "Trophy" => tc!("verification emoji", "Trophy"),
            "Ball" => tc!("verification emoji", "Ball"),
            "Guitar" => tc!("verification emoji", "Guitar"),
            "Trumpet" => tc!("verification emoji", "Trumpet"),
            "Bell" => tc!("verification emoji", "Bell"),
            "Anchor" => tc!("verification emoji", "Anchor"),
            "Headphones" => tc!("verification emoji", "Headphones"),
            "Folder" => tc!("verification emoji", "Folder"),
            "Pin" => tc!("verification emoji", "Pin"),
            other => other,
        }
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

/// Human-readable explanation of why a flow ended. `fallback` is the
/// reason the SDK or the other side gave, used for unusual codes.
/// `own_session` says that both sides are sessions of this account, not two
/// people.
pub fn cancel_message(kind: CancelKind, by_us: bool, fallback: &str, own_session: bool) -> String {
    match kind {
        CancelKind::User if by_us => t!("You cancelled the verification.").to_owned(),
        CancelKind::User if own_session => t!("The verification was cancelled on the other device.").to_owned(),
        CancelKind::User => t!("The other person cancelled the verification.").to_owned(),
        CancelKind::Timeout if own_session => t!("Nobody answered in time. Make sure the other device is online and has Diddy or Element open, then try again.").to_owned(),
        CancelKind::Timeout => t!("Nobody answered in time. Make sure the other person has Diddy or Element open, then try again.").to_owned(),
        CancelKind::Mismatch if own_session => t!("This session stays unverified. If the emojis really were different, someone may be trying to intercept your messages: only try again if you are sure both devices are yours.").to_owned(),
        CancelKind::Mismatch => t!("This person stays unverified. If the emojis really were different, someone may be trying to intercept your messages. Ask them in person or on the phone before you try again.").to_owned(),
        CancelKind::KeyMismatch if own_session => t!("The devices could not confirm each other's keys, so the verification was stopped. This session stays unverified.").to_owned(),
        CancelKind::KeyMismatch => t!("Diddy and the other person could not confirm each other's keys, so the verification was stopped. This person stays unverified.").to_owned(),
        CancelKind::AcceptedElsewhere => {
            t!("Another session already accepted this request.").to_owned()
        }
        CancelKind::Other if fallback.is_empty() => {
            t!("The verification was cancelled.").to_owned()
        }
        CancelKind::Other => t!("The verification failed: {{reason}}.", reason = fallback),
    }
}

/// [`cancel_message`] for matrix-sdk's cancel info.
pub fn cancelled_stage(info: &CancelInfo, own_session: bool) -> VerificationStage {
    let kind = CancelKind::from(info.cancel_code());
    let by_us = info.cancelled_by_us();
    VerificationStage::Cancelled {
        reason: cancel_message(kind, by_us, info.reason(), own_session),
        by_us,
        kind,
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

/// Setup and restore must agree on every character, including whitespace.
pub fn recovery_input(input: &str) -> String {
    input.to_owned()
}

/// Even a grouped key can be a passphrase. Only use this fallback after
/// the SDK rejects the exact secret.
pub(crate) fn compact_recovery_key(input: &str) -> Option<String> {
    (input.contains(char::is_whitespace) && looks_like_recovery_key(input))
        .then(|| input.split_whitespace().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_send_is_explained() {
        let (text, verify) = refused_send(&QueueWedgeError::CrossVerificationRequired).unwrap();
        assert!(text.starts_with("This session is not verified."));
        assert!(verify);
        let users = vec![matrix_sdk::ruma::user_id!("@bob:example.org").to_owned()];
        let (text, verify) = refused_send(&QueueWedgeError::IdentityViolations { users }).unwrap();
        assert!(text.contains("@bob:example.org"));
        assert!(!verify);
        assert!(refused_send(&QueueWedgeError::MissingMediaContent).is_none());
    }

    #[test]
    fn another_unsigned_device_needs_a_trusted_signer() {
        let mut status = EncryptionStatus {
            has_identity: true,
            device: DeviceVerification::Unverified,
            ..Default::default()
        };
        assert!(!status.can_verify_another_device());
        status.device = DeviceVerification::Verified;
        assert!(!status.can_verify_another_device());
        status.cross_signing.has_self_signing = true;
        assert!(status.can_verify_another_device());
        status.device = DeviceVerification::Unverified;
        assert!(!status.can_verify_another_device());
    }

    #[test]
    fn unsigned_sessions_still_receive_requests() {
        assert!(can_receive_request(false, false, false, true));
        assert!(!can_receive_request(true, false, false, true));
        assert!(!can_receive_request(false, true, false, true));
        assert!(!can_receive_request(false, false, true, true));
        // No Olm key: the to-device message could not be encrypted.
        assert!(!can_receive_request(false, false, false, false));
    }

    fn cancelled_user(by_us: bool, kind: CancelKind) -> VerificationStage {
        VerificationStage::Cancelled {
            reason: "x".into(),
            by_us,
            kind,
        }
    }

    #[test]
    fn a_withdrawn_unanswered_request_ends_quietly() {
        let withdrawn =
            withdrawn_if_unanswered(cancelled_user(false, CancelKind::User), true, true);
        assert!(withdrawn.is_quiet_end());
        // Already answered: the user is told.
        let answered =
            withdrawn_if_unanswered(cancelled_user(false, CancelKind::User), true, false);
        assert!(!answered.is_quiet_end());
        // Another user withdrawing is not ours to hide.
        let other_user =
            withdrawn_if_unanswered(cancelled_user(false, CancelKind::User), false, true);
        assert!(!other_user.is_quiet_end());
        // Timeouts and mismatches stay visible.
        let mismatch =
            withdrawn_if_unanswered(cancelled_user(false, CancelKind::Mismatch), true, true);
        assert!(!mismatch.is_quiet_end());
        assert_eq!(
            withdrawn_if_unanswered(VerificationStage::Done, true, true),
            VerificationStage::Done
        );
    }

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
    fn every_emoji_of_the_specification_has_a_label() {
        // One arm per emoji: in English each name is its own label.
        let source = include_str!("encryption.rs");
        assert_eq!(
            source
                .matches(concat!("=> tc!(\"verification ", "emoji\", "))
                .count(),
            64
        );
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
    fn cancel_codes_map_to_kinds() {
        assert_eq!(CancelKind::from(&CancelCode::User), CancelKind::User);
        assert_eq!(CancelKind::from(&CancelCode::Timeout), CancelKind::Timeout);
        assert_eq!(
            CancelKind::from(&CancelCode::MismatchedSas),
            CancelKind::Mismatch
        );
        assert_eq!(
            CancelKind::from(&CancelCode::KeyMismatch),
            CancelKind::KeyMismatch
        );
        assert_eq!(
            CancelKind::from(&CancelCode::UserMismatch),
            CancelKind::KeyMismatch
        );
        assert_eq!(
            CancelKind::from(&CancelCode::Accepted),
            CancelKind::AcceptedElsewhere
        );
        assert_eq!(
            CancelKind::from(&CancelCode::UnknownMethod),
            CancelKind::Other
        );
    }

    #[test]
    fn cancel_messages() {
        let own = |kind, by_us, fallback| cancel_message(kind, by_us, fallback, true);
        assert_eq!(
            own(CancelKind::User, true, ""),
            "You cancelled the verification."
        );
        assert!(own(CancelKind::User, false, "").contains("other device"));
        assert!(own(CancelKind::Timeout, true, "").contains("in time"));
        assert!(own(CancelKind::Mismatch, true, "").contains("This session stays unverified"));
        assert!(own(CancelKind::KeyMismatch, false, "").contains("keys"));
        assert!(own(CancelKind::AcceptedElsewhere, false, "").contains("Another session"));
        assert_eq!(
            own(CancelKind::Other, false, "Unknown method"),
            "The verification failed: Unknown method."
        );
        assert_eq!(
            own(CancelKind::Other, false, ""),
            "The verification was cancelled."
        );
    }

    #[test]
    fn a_flow_with_a_person_speaks_of_that_person() {
        for kind in [
            CancelKind::User,
            CancelKind::Timeout,
            CancelKind::Mismatch,
            CancelKind::KeyMismatch,
        ] {
            let text = cancel_message(kind, false, "", false);
            for own in ["device", "This session", "your devices", "yours"] {
                assert!(!text.contains(own), "{kind:?}: {text}");
            }
        }
        assert!(
            cancel_message(CancelKind::Mismatch, true, "", false)
                .starts_with("This person stays unverified.")
        );
    }

    #[test]
    fn only_a_signature_that_holds_is_verified() {
        use PersonTrust::{Changed, NoIdentity, Unverified, Verified};
        for (has_identity, verified, violated, trust) in [
            (false, false, false, NoIdentity),
            (false, true, true, NoIdentity),
            (true, false, false, Unverified),
            (true, true, false, Verified),
            (true, false, true, Changed),
            (true, true, true, Changed),
        ] {
            assert_eq!(person_trust(has_identity, verified, violated), trust);
        }
    }

    #[test]
    fn only_a_session_that_can_sign_people_asks_them() {
        let able = EncryptionStatus {
            has_identity: true,
            device: DeviceVerification::Verified,
            cross_signing: CrossSigningStatus {
                has_master: true,
                has_self_signing: true,
                has_user_signing: true,
            },
            ..Default::default()
        };
        assert_eq!(ask_person(&able, true), AskPerson::Yes);
        assert_eq!(ask_person(&able, false), AskPerson::NoChat);

        let mut no_key = able;
        no_key.cross_signing.has_user_signing = false;
        let mut unverified = able;
        unverified.device = DeviceVerification::Unverified;
        let mut unknown = able;
        unknown.device = DeviceVerification::Unknown;
        let mut no_identity = able;
        no_identity.has_identity = false;
        for status in [no_key, unverified, unknown, no_identity] {
            assert!(!status.can_verify_people());
            assert_eq!(ask_person(&status, true), AskPerson::VerifyYourselfFirst);
            assert_eq!(ask_person(&status, false), AskPerson::VerifyYourselfFirst);
        }
    }

    fn cancelled(kind: CancelKind, by_us: bool) -> VerificationStage {
        VerificationStage::Cancelled {
            reason: String::new(),
            by_us,
            kind,
        }
    }

    #[test]
    fn stage_finished() {
        assert!(VerificationStage::Done.is_finished());
        assert!(cancelled(CancelKind::User, true).is_finished());
        assert!(!VerificationStage::Confirming.is_finished());
        assert!(!VerificationStage::Incoming.is_finished());
    }

    #[test]
    fn only_own_cancels_and_requests_taken_elsewhere_end_quietly() {
        assert!(cancelled(CancelKind::User, true).is_quiet_end());
        assert!(cancelled(CancelKind::AcceptedElsewhere, false).is_quiet_end());
        // Pressing "They don't match" cancels from this side, but the user
        // must still read what that means.
        assert!(!cancelled(CancelKind::Mismatch, true).is_quiet_end());
        // The SDK cancels an unanswered request locally.
        assert!(!cancelled(CancelKind::Timeout, true).is_quiet_end());
        assert!(!cancelled(CancelKind::User, false).is_quiet_end());
        assert!(!cancelled(CancelKind::KeyMismatch, true).is_quiet_end());
        assert!(!cancelled(CancelKind::Other, true).is_quiet_end());
        assert!(!VerificationStage::Done.is_quiet_end());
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
    fn setup_and_recovery_preserve_exact_passphrases() {
        for passphrase in [
            "  correct horse  battery ",
            "\u{2003}secret\u{a0}",
            " \t ",
            KEY,
        ] {
            assert_eq!(recovery_input(passphrase), passphrase);
        }
        assert!(recovery_input("").is_empty());
    }

    #[test]
    fn only_grouped_keys_get_a_compact_retry() {
        let pasted = format!("  {}\n", KEY.replace(' ', "\r\n"));
        let compact: String = KEY.split_whitespace().collect();
        assert_eq!(recovery_input(&pasted), pasted);
        assert_eq!(
            compact_recovery_key(&pasted).as_deref(),
            Some(compact.as_str())
        );
        assert_eq!(compact_recovery_key(&compact), None);
        assert_eq!(compact_recovery_key("  correct horse  battery "), None);
    }

    #[test]
    fn password_required_is_detectable() {
        let err = anyhow::Error::new(PasswordRequired);
        assert!(is_password_required(&err));
        assert!(!is_password_required(&anyhow::anyhow!("other")));
    }
}
