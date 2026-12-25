//! Warnings about who a message in an encrypted room really comes from: the
//! SDK's lax shield as plain data, which of them are drawn, and their words.
//!
//! The SDK calls every message without encryption "sent in clear" if the room
//! is encrypted now, also those from before encryption was turned on. Which of
//! the two it is, is decided by what is certain, in this order:
//!
//! 1. The place in the list ([`warning_at`]). Above the line that turned
//!    encryption on: from before, no warning. Below that line or below an
//!    encrypted message: sent in clear.
//! 2. The place in the room's main timeline ([`places`]), for a thread or the
//!    view around a linked message, which have only a part of the history. The
//!    main timeline has everything from some point up to now, so a message in
//!    it with no such line below was sent in clear.
//! 3. The time ([`sent_by_time`]), which the sender's server picks. It counts
//!    only against the message: one that claims to be from after the room was
//!    encrypted was sent in clear. One that claims to be older may be, or may
//!    be backdated, so it gets a grey warning that says so, without a mark.

pub(crate) mod refresh;

use std::collections::HashMap;

use diddy_i18n::t;
use matrix_sdk::Room;
use matrix_sdk::deserialized_responses::{EncryptionInfo, SyncOrStrippedState};
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::{EventId, OwnedEventId};
use matrix_sdk_ui::timeline::{
    TimelineEventShieldState as Shield, TimelineEventShieldStateCode as Code,
};

use crate::timeline::{EventContent, EventItem, ItemKind, TimelineItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrustSeverity {
    /// Something is wrong with this message.
    Red,
    /// Nothing is known to be wrong, but nothing can be checked either.
    Grey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrustReason {
    AuthenticityNotGuaranteed,
    UnknownDevice,
    UnsignedDevice,
    UnverifiedIdentity,
    VerificationViolation,
    MismatchedSender,
    SentInClear,
    /// Not encrypted, and nothing tells whether the room was at that time.
    MaybeBeforeEncryption,
}

impl TrustReason {
    pub fn text(self) -> &'static str {
        match self {
            Self::AuthenticityNotGuaranteed => t!(
                "Who sent this can't be confirmed on this device, for example because the key came from your backup"
            ),
            Self::UnknownDevice => {
                t!("Sent from an unknown or deleted device, so the sender can't be checked")
            }
            Self::UnsignedDevice => t!("Sent from a device its owner has not verified"),
            Self::UnverifiedIdentity => t!("Sent by someone you have not verified"),
            Self::VerificationViolation => {
                t!("The sender's identity changed after you verified them")
            }
            Self::MismatchedSender => t!(
                "The sender does not match the device that encrypted this message, so it may be forged"
            ),
            Self::SentInClear => t!("Not encrypted, although this room is"),
            Self::MaybeBeforeEncryption => t!(
                "Not encrypted. It may be from before this room was encrypted, which can't be checked here"
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TrustWarning {
    pub severity: TrustSeverity,
    pub reason: TrustReason,
}

impl TrustWarning {
    /// Whether the message itself carries a mark. A grey warning is what every
    /// message restored from key backup gets, so a mark would cover whole
    /// histories and teach people to ignore the red ones. Element Web draws a
    /// grey padlock on each; we only explain it in the message's menu.
    pub fn marks_message(self) -> bool {
        self.severity == TrustSeverity::Red
    }
}

/// The warning for a message with `shield`. The severity is the SDK's.
pub(crate) fn warning(
    shield: Shield,
    is_state: bool,
    content: &EventContent,
) -> Option<TrustWarning> {
    // State events are never encrypted, so "sent in clear" would be wrong for
    // them (the SDK does not exempt them), and a deleted or unreadable message
    // has nothing left to vouch for.
    let exempt = is_state
        || matches!(
            content,
            EventContent::State(_)
                | EventContent::Redacted { .. }
                | EventContent::UnableToDecrypt { .. }
        );
    if exempt { None } else { of_shield(shield) }
}

/// The warning for what the SDK says about how a message was encrypted. Lax
/// mode: none for people we never tried to verify.
pub(crate) fn of_encryption(info: &EncryptionInfo) -> Option<TrustWarning> {
    of_shield(info.verification_state.to_shield_state_lax().into())
}

pub(crate) fn of_shield(shield: Shield) -> Option<TrustWarning> {
    let (severity, code) = match shield {
        Shield::Red { code } => (TrustSeverity::Red, code),
        Shield::Grey { code } => (TrustSeverity::Grey, code),
        Shield::None => return None,
    };
    let reason = match code {
        Code::AuthenticityNotGuaranteed => TrustReason::AuthenticityNotGuaranteed,
        Code::UnknownDevice => TrustReason::UnknownDevice,
        Code::UnsignedDevice => TrustReason::UnsignedDevice,
        Code::UnverifiedIdentity => TrustReason::UnverifiedIdentity,
        Code::VerificationViolation => TrustReason::VerificationViolation,
        Code::MismatchedSender => TrustReason::MismatchedSender,
        Code::SentInClear => TrustReason::SentInClear,
    };
    Some(TrustWarning { severity, reason })
}

/// Whether `shield` is the SDK's "sent in clear".
pub(crate) fn is_clear(shield: Shield) -> bool {
    matches!(
        shield,
        Shield::Red {
            code: Code::SentInClear
        }
    )
}

/// What is known about when a message without encryption was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    BeforeEncryption,
    SinceEncryption,
    Unknown,
}

/// The warning for a message without encryption in a room that is encrypted.
pub(crate) fn clear_warning(sent: Sent) -> Option<TrustWarning> {
    let (severity, reason) = match sent {
        Sent::BeforeEncryption => return None,
        Sent::SinceEncryption => (TrustSeverity::Red, TrustReason::SentInClear),
        Sent::Unknown => (TrustSeverity::Grey, TrustReason::MaybeBeforeEncryption),
    };
    Some(TrustWarning { severity, reason })
}

/// When the messages of the room's main timeline were sent, by their place.
/// `newest_first` has the event ID and whether the event turned encryption on.
/// A message that is not in the result is not loaded there, which says nothing
/// about its age.
pub(crate) fn places<'a>(
    newest_first: impl IntoIterator<Item = (&'a EventId, bool)>,
) -> HashMap<OwnedEventId, Sent> {
    let mut sent = Sent::SinceEncryption;
    newest_first
        .into_iter()
        .map(|(id, turns_on_encryption)| {
            if turns_on_encryption {
                sent = Sent::BeforeEncryption;
            }
            (id.to_owned(), sent)
        })
        .collect()
}

/// When a message was sent, by its time alone. Nobody gains from dating a
/// message too late: that only earns it the mark.
pub(crate) fn sent_by_time(sent_ms: u64, encrypted_since_ms: Option<u64>) -> Sent {
    match encrypted_since_ms {
        Some(since) if sent_ms >= since => Sent::SinceEncryption,
        _ => Sent::Unknown,
    }
}

/// The time of the event the room's encryption settings come from. That is the
/// last change of them, so it can be later than the first encrypted message,
/// but never earlier.
pub(crate) async fn encrypted_since(room: &Room) -> Option<u64> {
    let event = room
        .get_state_event_static::<RoomEncryptionEventContent>()
        .await
        .ok()??;
    match event.deserialize().ok()? {
        SyncOrStrippedState::Sync(event) => Some(u64::from(event.origin_server_ts().0)),
        SyncOrStrippedState::Stripped(_) => None,
    }
}

/// The warning of the message at `ix` of a timeline, after what its place in
/// `items` says about a message without encryption.
pub fn warning_at(items: &[TimelineItem], ix: usize) -> Option<TrustWarning> {
    let ItemKind::Event(shown) = &items.get(ix)?.kind else {
        return None;
    };
    let warning = shown.trust?;
    if !matches!(
        warning.reason,
        TrustReason::SentInClear | TrustReason::MaybeBeforeEncryption
    ) {
        return Some(warning);
    }
    let any = |items: &[TimelineItem], is: fn(&EventItem) -> bool| {
        items
            .iter()
            .any(|item| matches!(&item.kind, ItemKind::Event(event) if is(event)))
    };
    if any(&items[ix + 1..], |e| e.turns_on_encryption) {
        return clear_warning(Sent::BeforeEncryption);
    }
    if any(&items[..ix], |e| e.turns_on_encryption || e.encrypted) {
        return clear_warning(Sent::SinceEncryption);
    }
    Some(warning)
}

#[cfg(test)]
mod server_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_text;

    const CODES: [(Code, TrustReason); 7] = [
        (
            Code::AuthenticityNotGuaranteed,
            TrustReason::AuthenticityNotGuaranteed,
        ),
        (Code::UnknownDevice, TrustReason::UnknownDevice),
        (Code::UnsignedDevice, TrustReason::UnsignedDevice),
        (Code::UnverifiedIdentity, TrustReason::UnverifiedIdentity),
        (
            Code::VerificationViolation,
            TrustReason::VerificationViolation,
        ),
        (Code::MismatchedSender, TrustReason::MismatchedSender),
        (Code::SentInClear, TrustReason::SentInClear),
    ];

    fn text() -> EventContent {
        EventContent::Unsupported
    }

    #[test]
    fn every_code_keeps_the_sdks_severity_and_only_red_marks() {
        for (code, reason) in CODES {
            for (shield, severity) in [
                (Shield::Red { code }, TrustSeverity::Red),
                (Shield::Grey { code }, TrustSeverity::Grey),
            ] {
                let got = warning(shield, false, &text()).expect("a warning");
                assert_eq!(got, TrustWarning { severity, reason });
                assert_eq!(got.marks_message(), severity == TrustSeverity::Red);
            }
        }
        assert_eq!(warning(Shield::None, false, &text()), None);
    }

    #[test]
    fn every_reason_has_its_own_words() {
        let words: std::collections::HashSet<_> = CODES
            .iter()
            .map(|(_, reason)| reason.text())
            .chain([TrustReason::MaybeBeforeEncryption.text()])
            .collect();
        assert_eq!(words.len(), CODES.len() + 1);
        assert!(words.iter().all(|w| !w.is_empty()));
    }

    #[test]
    fn state_events_and_messages_without_content_get_none() {
        let shield = Shield::Red {
            code: Code::SentInClear,
        };
        assert_eq!(warning(shield, true, &text()), None);
        for content in [
            EventContent::State(state_text::call_started("x")),
            EventContent::Redacted { reason: None },
            EventContent::UnableToDecrypt {
                why: crate::timeline::Undecryptable::WaitingForKey,
            },
        ] {
            assert_eq!(warning(shield, false, &content), None, "{content:?}");
        }
    }

    /// What stands in a list, oldest first.
    #[derive(Clone, Copy)]
    enum Row {
        /// A message without encryption, and what its core knows of its age.
        Clear(Sent),
        Encrypted,
        /// An encrypted message with something else wrong.
        Forged,
        TurnsOn,
    }

    fn item(row: Row) -> TimelineItem {
        TimelineItem {
            id: String::new(),
            kind: ItemKind::Event(crate::EventItem {
                event_id: None,
                transaction_id: None,
                sender: crate::UserRef {
                    id: "@a:x".into(),
                    name: "a".into(),
                    avatar_url: None,
                },
                timestamp_ms: 0,
                is_own: false,
                send_state: crate::SendState::Sent,
                read_receipts: Vec::new(),
                content: text(),
                category: Default::default(),
                is_state: false,
                mentions_me: false,
                card: None,
                card_action: false,
                trust: match row {
                    Row::Clear(sent) => clear_warning(sent),
                    Row::Forged => Some(TrustWarning {
                        severity: TrustSeverity::Red,
                        reason: TrustReason::MismatchedSender,
                    }),
                    Row::Encrypted | Row::TurnsOn => None,
                },
                turns_on_encryption: matches!(row, Row::TurnsOn),
                encrypted: matches!(row, Row::Encrypted | Row::Forged),
                relations: Default::default(),
            }),
        }
    }

    fn reasons(rows: &[Row]) -> Vec<Option<TrustReason>> {
        let items: Vec<_> = rows.iter().copied().map(item).collect();
        assert_eq!(warning_at(&items, items.len()), None);
        (0..items.len())
            .map(|ix| warning_at(&items, ix).map(|warning| warning.reason))
            .collect()
    }

    const CLEAR: Option<TrustReason> = Some(TrustReason::SentInClear);
    const MAYBE: Option<TrustReason> = Some(TrustReason::MaybeBeforeEncryption);
    const FORGED: Option<TrustReason> = Some(TrustReason::MismatchedSender);

    #[test]
    fn messages_from_before_encryption_are_not_called_sent_in_clear() {
        use Row::{Clear, Forged, TurnsOn};
        use Sent::SinceEncryption;
        assert_eq!(
            reasons(&[
                Clear(SinceEncryption),
                Forged,
                TurnsOn,
                Clear(SinceEncryption)
            ]),
            [None, FORGED, None, CLEAR]
        );
        // The main timeline without that line: everything here came after it.
        assert_eq!(reasons(&[Clear(SinceEncryption)]), [CLEAR]);
    }

    #[test]
    fn a_part_of_the_history_marks_only_what_is_certain() {
        use Row::{Clear, Encrypted, TurnsOn};
        use Sent::Unknown;
        // A thread from before encryption that went on after it: what stands
        // below an encrypted reply is certain, whatever time it claims.
        assert_eq!(
            reasons(&[Clear(Unknown), Clear(Unknown), Encrypted, Clear(Unknown)]),
            [MAYBE, MAYBE, None, CLEAR]
        );
        assert_eq!(
            reasons(&[Clear(Unknown), TurnsOn, Clear(Unknown)]),
            [None, None, CLEAR]
        );
        // An encrypted message below says nothing: it may be years younger.
        assert_eq!(reasons(&[Clear(Unknown), Encrypted]), [MAYBE, None]);
        assert!(!clear_warning(Unknown).unwrap().marks_message());
    }

    #[test]
    fn the_main_timeline_tells_the_age_of_the_messages_it_has() {
        let [old, on, new, other] =
            ["$old:x", "$on:x", "$new:x", "$other:x"].map(|id| EventId::parse(id).unwrap());
        let all = places([(&*new, false), (&*on, true), (&*old, false)]);
        assert_eq!(all[&new], Sent::SinceEncryption);
        assert_eq!(all[&old], Sent::BeforeEncryption);
        // Not loaded there: that alone does not make it old.
        assert_eq!(all.get(&other), None);
        // Without the line everything loaded came after it.
        assert_eq!(places([(&*old, false)])[&old], Sent::SinceEncryption);
    }

    #[test]
    fn the_time_counts_only_against_a_message() {
        assert_eq!(sent_by_time(20, Some(20)), Sent::SinceEncryption);
        assert_eq!(sent_by_time(21, Some(20)), Sent::SinceEncryption);
        assert_eq!(sent_by_time(19, Some(20)), Sent::Unknown);
        assert_eq!(sent_by_time(19, None), Sent::Unknown);
    }
}
