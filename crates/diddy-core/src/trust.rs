//! Warnings about who a message in an encrypted room really comes from: the
//! SDK's lax shield as plain data, which of them are drawn, and their words.

use diddy_i18n::t;
use matrix_sdk_ui::timeline::{
    TimelineEventShieldState as Shield, TimelineEventShieldStateCode as Code,
};

use crate::timeline::{EventContent, ItemKind, TimelineItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustSeverity {
    /// Something is wrong with this message.
    Red,
    /// Nothing is known to be wrong, but nothing can be checked either.
    Grey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustReason {
    AuthenticityNotGuaranteed,
    UnknownDevice,
    UnsignedDevice,
    UnverifiedIdentity,
    VerificationViolation,
    MismatchedSender,
    SentInClear,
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
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    if exempt {
        return None;
    }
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

/// The warning of the message at `ix` of a timeline. The SDK asks whether the
/// room is encrypted now, so it calls messages from before that "sent in
/// clear" too; those stand above the line that turned encryption on. Their
/// place in the timeline decides and not their time, which the sender's server
/// picks and could backdate.
pub fn warning_at(items: &[TimelineItem], ix: usize) -> Option<TrustWarning> {
    let ItemKind::Event(event) = &items.get(ix)?.kind else {
        return None;
    };
    let warning = event.trust?;
    let before_encryption = warning.reason == TrustReason::SentInClear
        && items[ix + 1..]
            .iter()
            .any(|item| matches!(&item.kind, ItemKind::Event(e) if e.turns_on_encryption));
    (!before_encryption).then_some(warning)
}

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
        let words: std::collections::HashSet<_> =
            CODES.iter().map(|(_, reason)| reason.text()).collect();
        assert_eq!(words.len(), CODES.len());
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

    fn item(reason: Option<TrustReason>, turns_on_encryption: bool) -> TimelineItem {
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
                trust: reason.map(|reason| TrustWarning {
                    severity: TrustSeverity::Red,
                    reason,
                }),
                turns_on_encryption,
                relations: Default::default(),
            }),
        }
    }

    #[test]
    fn messages_from_before_encryption_are_not_called_sent_in_clear() {
        let clear = Some(TrustReason::SentInClear);
        let items = [
            item(clear, false),
            item(Some(TrustReason::MismatchedSender), false),
            item(None, true),
            item(clear, false),
        ];
        assert_eq!(warning_at(&items, 0), None);
        assert!(warning_at(&items, 1).is_some());
        assert_eq!(warning_at(&items, 2), None);
        assert!(warning_at(&items, 3).is_some());
        assert_eq!(warning_at(&items, 4), None);
        // Without that line loaded, everything here came after it.
        assert!(warning_at(&items[..2], 0).is_some());
    }
}
